//! Ingress forwarder: tenant header → fleet route → process relay.
//!
//! The ingress is the only component that sees both the request and
//! the fleet. It extracts the tenant from the `x-atto-tenant` header,
//! asks [`Fleet::route`] for the hosting process, and relays the raw
//! request bytes over a bounded TCP connection. It never parses the
//! envelope — that remains `runtime`'s authority — and it fails
//! closed on missing/invalid tenants, unknown tenants, and oversized
//! responses.

use crate::routing::{Fleet, ProcessId, RouteError};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Maximum relayed response size (256 KiB, matching the envelope cap).
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// Maximum relayed request size.
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
/// TCP connect timeout for a relay.
pub const RELAY_TIMEOUT: Duration = Duration::from_secs(2);

/// Where a request should be forwarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardTarget {
    /// Process hosting the tenant-vm.
    pub process: ProcessId,
    /// Address to connect to.
    pub address: String,
}

/// Ingress errors. All fail closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngressError {
    /// `x-atto-tenant` header missing or empty.
    MissingTenant,
    /// Tenant identifier is invalid.
    InvalidTenant,
    /// Tenant is not placed on any process.
    UnknownTenant,
    /// No healthy process with capacity.
    NoHealthyProcess,
    /// Request exceeds the size bound.
    RequestTooLarge,
    /// Response exceeds the size bound.
    ResponseTooLarge,
    /// Relay I/O failure (connect, write, read).
    RelayFailed,
}

impl std::fmt::Display for IngressError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for IngressError {}

/// Extract the tenant from request headers (case-insensitive name).
///
/// # Errors
/// Returns [`IngressError::MissingTenant`] or
/// [`IngressError::InvalidTenant`].
pub fn tenant_from_headers(headers: &[(String, String)]) -> Result<String, IngressError> {
    let value = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-atto-tenant"))
        .map(|(_, v)| v.as_str())
        .ok_or(IngressError::MissingTenant)?;
    if value.is_empty()
        || value.len() > crate::routing::MAX_TENANT_ID_LEN
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(IngressError::InvalidTenant);
    }
    Ok(value.to_owned())
}

/// Resolve a tenant to its forward target via the fleet.
///
/// # Errors
/// Returns [`IngressError`] for unknown tenants or when no healthy
/// process can host the tenant.
pub fn resolve(fleet: &mut Fleet, tenant: &str) -> Result<ForwardTarget, IngressError> {
    let route = fleet.route(tenant).map_err(|e| match e {
        RouteError::UnknownTenant => IngressError::UnknownTenant,
        RouteError::NoHealthyProcess => IngressError::NoHealthyProcess,
        RouteError::InvalidTenantId => IngressError::InvalidTenant,
        _ => IngressError::NoHealthyProcess,
    })?;
    let address = fleet
        .address_of(&route.process)
        .ok_or(IngressError::NoHealthyProcess)?;
    Ok(ForwardTarget {
        process: route.process,
        address,
    })
}

/// Relay raw request bytes to a target and return the raw response.
///
/// Bounded: request and response are capped, the connect is timed
/// out, and the read stops at the cap instead of buffering forever.
///
/// # Errors
/// Returns [`IngressError`] on oversize input/output or I/O failure.
pub fn relay(target: &ForwardTarget, request: &[u8]) -> Result<Vec<u8>, IngressError> {
    if request.len() > MAX_REQUEST_BYTES {
        return Err(IngressError::RequestTooLarge);
    }
    let mut addrs = target
        .address
        .to_socket_addrs()
        .map_err(|_| IngressError::RelayFailed)?;
    let addr = addrs.next().ok_or(IngressError::RelayFailed)?;
    let mut stream =
        TcpStream::connect_timeout(&addr, RELAY_TIMEOUT).map_err(|_| IngressError::RelayFailed)?;
    stream
        .set_read_timeout(Some(RELAY_TIMEOUT))
        .map_err(|_| IngressError::RelayFailed)?;
    stream
        .set_write_timeout(Some(RELAY_TIMEOUT))
        .map_err(|_| IngressError::RelayFailed)?;
    stream
        .write_all(request)
        .map_err(|_| IngressError::RelayFailed)?;
    let mut response = Vec::with_capacity(4096);
    stream
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut response)
        .map_err(|_| IngressError::RelayFailed)?;
    if response.len() > MAX_RESPONSE_BYTES {
        return Err(IngressError::ResponseTooLarge);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn fleet() -> Fleet {
        let mut f = Fleet::new();
        f.register_process(ProcessId("p1".into()), "127.0.0.1:7400".into(), 10)
            .unwrap();
        f.place("acme").unwrap();
        f
    }

    #[test]
    fn tenant_header_extraction_is_case_insensitive_and_validated() {
        assert_eq!(
            tenant_from_headers(&[("X-Atto-Tenant".into(), "acme".into())]).unwrap(),
            "acme"
        );
        assert_eq!(tenant_from_headers(&[]), Err(IngressError::MissingTenant));
        assert_eq!(
            tenant_from_headers(&[("x-atto-tenant".into(), "bad tenant!".into())]),
            Err(IngressError::InvalidTenant)
        );
    }

    #[test]
    fn resolve_uses_fleet_route_and_address() {
        let mut f = fleet();
        let target = resolve(&mut f, "acme").unwrap();
        assert_eq!(target.process, ProcessId("p1".into()));
        assert_eq!(target.address, "127.0.0.1:7400");
        assert_eq!(resolve(&mut f, "ghost"), Err(IngressError::UnknownTenant));
    }

    #[test]
    fn relay_round_trips_through_a_mock_process() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4];
            stream.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"ping");
            stream.write_all(b"pong").unwrap();
        });
        let target = ForwardTarget {
            process: ProcessId("mock".into()),
            address: addr.to_string(),
        };
        assert_eq!(relay(&target, b"ping").unwrap(), b"pong");
        handle.join().unwrap();
    }

    #[test]
    fn relay_rejects_oversized_request_before_connecting() {
        let target = ForwardTarget {
            process: ProcessId("mock".into()),
            address: "127.0.0.1:1".into(),
        };
        let big = vec![0u8; MAX_REQUEST_BYTES + 1];
        assert_eq!(relay(&target, &big), Err(IngressError::RequestTooLarge));
    }
}

//! Only configured origins can cause DNS lookups. The checked addresses are
//! supplied directly to the HTTP client, including the port from the origin.
use super::Failure;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
};
use url::{Host, Url};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RemoteOrigin {
    origin: String,
    #[serde(default)]
    private_address: Option<IpAddr>,
}

#[derive(Default)]
pub(super) struct Policy {
    routes: BTreeMap<String, BTreeMap<String, Option<IpAddr>>>,
    pub private_hosts: BTreeSet<String>,
}

const INVALID: &str = "Invalid remoteImages origin or privateAddress";

impl Policy {
    pub fn new(config: BTreeMap<String, Vec<RemoteOrigin>>) -> Result<Self, &'static str> {
        let mut policy = Self::default();
        for (vault, entries) in config {
            if !(1..=64).contains(&entries.len()) {
                return Err(INVALID);
            }
            let mut routes = BTreeMap::new();
            for entry in entries {
                let url = Url::parse(&entry.origin).map_err(|_| INVALID)?;
                let origin = url.origin().ascii_serialization();
                // Require a canonical origin with no path, credentials or query.
                if !matches!(url.scheme(), "https" | "http")
                    || url.port() == Some(0)
                    || entry.origin.strip_suffix('/').unwrap_or(&entry.origin) != origin
                    || entry.origin.len() > 512
                {
                    return Err(INVALID);
                }
                let host = url.host().ok_or(INVALID)?;
                let pin = entry.private_address;
                if let Some(ip) = pin {
                    let allowed = match ip {
                        IpAddr::V4(ip) => ip.is_private(),
                        // EC2 exposes metadata and other services inside ULA space.
                        IpAddr::V6(ip) => {
                            ip.is_unique_local() && !ip.segments().starts_with(&[0xfd00, 0xec2])
                        }
                    };
                    if !allowed {
                        return Err(INVALID);
                    }
                    policy
                        .private_hosts
                        .insert(url.host_str().ok_or(INVALID)?.into());
                }
                let valid = match host {
                    Host::Domain(name) => valid_name(name, pin.is_some()),
                    Host::Ipv4(ip) => pin.map_or_else(|| public(ip.into()), |p| p == ip),
                    Host::Ipv6(ip) => pin.map_or_else(|| public(ip.into()), |p| p == ip),
                };
                if !valid || routes.insert(origin, pin).is_some() {
                    return Err(INVALID);
                }
            }
            policy.routes.insert(vault, routes);
        }
        Ok(policy)
    }

    pub fn authorize(&self, vault: &str, url: &Url) -> Result<Option<IpAddr>, Failure> {
        if !url.username().is_empty()
            || url.password().is_some()
            || !matches!(url.scheme(), "http" | "https")
        {
            return Err(Failure::Denied);
        }
        self.routes
            .get(vault)
            .and_then(|routes| routes.get(&url.origin().ascii_serialization()))
            .copied()
            .ok_or(Failure::Denied)
    }
}

pub(crate) fn shareable(url: &Url, private_hosts: &BTreeSet<String>) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => valid_name(name, false) && !private_hosts.contains(name),
        Some(Host::Ipv4(ip)) => public(ip.into()),
        Some(Host::Ipv6(ip)) => public(ip.into()),
        None => false,
    }
}

fn valid_name(name: &str, pinned: bool) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        && name != "localhost"
        && !name.ends_with(".localhost")
        && (pinned
            || (name.contains('.')
                && ![".local", ".internal", ".home.arpa", ".svc", ".onion"]
                    .iter()
                    .any(|s| name.ends_with(s))))
}

// Conservative subset of unicast destinations. Exclude special-purpose,
// mapped, transition, documentation, metadata and platform service ranges.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            a != 0
                && a < 224
                && !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && !matches!(
                    (a, b, c),
                    (100, 64..=127, _) | (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _)
                )
                && v.octets() != [168, 63, 129, 16]
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xff)
                )
        }
    }
}

fn checked(addresses: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, Failure> {
    if addresses.is_empty()
        || addresses.len() > 64
        || addresses.iter().any(|addr| !public(addr.ip()))
    {
        return Err(Failure::Denied);
    }
    Ok(addresses)
}

pub(super) async fn resolve(url: &Url, pin: Option<IpAddr>) -> Result<Vec<SocketAddr>, Failure> {
    let port = url.port_or_known_default().ok_or(Failure::Denied)?;
    if let Some(ip) = pin {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let answers = match url.host().ok_or(Failure::Denied)? {
        Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Domain(name) => {
            // Absolute DNS name avoids Kubernetes search suffix expansion.
            let fqdn = format!("{name}.");
            tokio::net::lookup_host((fqdn.as_str(), port))
                .await
                .map_err(|_| Failure::Network)?
                .take(65)
                .collect()
        }
    };
    checked(answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(origin: &str, address: Option<&str>) -> Result<Policy, &'static str> {
        Policy::new(BTreeMap::from([(
            "A".into(),
            vec![RemoteOrigin {
                origin: origin.into(),
                private_address: address.map(|ip| ip.parse().unwrap()),
            }],
        )]))
    }

    #[test]
    fn exact_origin_per_vault_with_no_userinfo_or_implicit_private_destinations() {
        let policy = config("https://assets.example.org", None).unwrap();
        let route = |vault, raw| policy.authorize(vault, &Url::parse(raw).unwrap());
        let url = "https://assets.example.org/photo?q=1";
        assert_eq!(route("A", url), Ok(None));
        assert_eq!(route("B", url), Err(Failure::Denied));
        for raw in [
            "http://assets.example.org/photo",
            "https://assets.example.org:8080/x",
            "https://assets.example.org.other.test/x",
            "https://user@assets.example.org/x",
            "https://assets.example.org@other.test/x",
            "file:///photo",
        ] {
            assert_eq!(route("A", raw), Err(Failure::Denied));
        }
        for bad in [
            "https://*.example.org",
            "http://localhost",
            "http://127.1",
            "http://0x7f000001",
            "http://[::ffff:127.0.0.1]",
            "http://169.254.169.254",
            "http://172.20.0.1",
            "http://example.org/a",
            "https://example.org?x",
            "http://api.svc.cluster.local",
            "http://[::1]",
            "http://example.org:0",
        ] {
            assert!(config(bad, None).is_err(), "{bad}");
        }
    }

    #[test]
    fn fail_closed_on_any_nonpublic_answer() {
        let good = "93.184.216.34:443".parse().unwrap();
        assert!(checked(vec![good]).is_ok());
        assert!(checked(vec![]).is_err());
        assert!(checked(vec![good; 65]).is_err());
        for ip in [
            "0.0.0.0",
            "100.100.100.200",
            "168.63.129.16",
            "169.254.169.254",
            "127.0.0.1",
            "10.1.1.1",
            "192.168.12.45",
            "198.18.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.0.1",
            "64:ff9b::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "ff02::1",
        ] {
            assert!(
                checked(vec![good, SocketAddr::new(ip.parse().unwrap(), 443)]).is_err(),
                "{ip}"
            );
        }
    }

    #[tokio::test]
    async fn private_route_bypasses_dns_and_is_excluded_from_provider_requests() {
        let origin = "http://photos.home.arpa:8080";
        let policy = config(origin, Some("192.168.1.5")).unwrap();
        let url = Url::parse(origin).unwrap();
        let pin = policy.authorize("A", &url).unwrap();
        assert_eq!(
            resolve(&url, pin).await.unwrap(),
            ["192.168.1.5:8080".parse::<SocketAddr>().unwrap()]
        );
        assert!(!shareable(&url, &policy.private_hosts));
        let pinned = config("https://assets.example.org", Some("10.1.2.3")).unwrap();
        assert!(!shareable(
            &Url::parse("http://assets.example.org:8080/a").unwrap(),
            &pinned.private_hosts
        ));
        assert!(shareable(
            &Url::parse("https://other.example.org/a").unwrap(),
            &pinned.private_hosts
        ));
        for ip in [
            "127.0.0.1",
            "::1",
            "169.254.169.254",
            "93.184.216.34",
            "0.0.0.0",
            "::ffff:10.1.1.1",
            "fd00:ec2::254",
        ] {
            assert!(config(origin, Some(ip)).is_err(), "{ip}");
        }
        assert!(config(origin, Some("fd12:3456::5")).is_ok());
        assert!(config("http://10.0.0.1", Some("10.0.0.2")).is_err());
    }
}

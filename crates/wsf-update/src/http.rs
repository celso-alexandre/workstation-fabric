//! The real [`Transport`]: HTTPS only, the OS trust store, no proxy, no cookies, no redirects
//! (`fetch` decides about those).

use std::io::Read;
use std::time::Duration;

use ureq::config::ConfigBuilder;
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
use ureq::typestate::AgentScope;

use crate::{Cap, Response, Transport, clean};

pub struct Https {
    agent: ureq::Agent,
}

/// Everything about the agent but TLS: no plain HTTP, no proxy from the environment, no
/// redirects followed, every status returned as an answer.
fn config() -> ConfigBuilder<AgentScope> {
    ureq::Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(concat!("workstation-fabric/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(10)))
}

/// The rustls `ring` provider, deprecated in rustls 0.23.48 because `ring` has no post-quantum
/// key exchange; see DECISIONS.md D12.
#[allow(deprecated)]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

impl Https {
    /// Loads the root certificates the OS trusts. Fails when there are none.
    pub fn new() -> Result<Self, String> {
        let found = rustls_native_certs::load_native_certs();
        if found.certs.is_empty() {
            return Err(format!(
                "no trusted root certificates found on this system: {:?}",
                found.errors
            ));
        }
        let roots: Vec<Certificate<'static>> = found
            .certs
            .iter()
            .map(|c| Certificate::from_der(c.as_ref()).to_owned())
            .collect();
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(provider()))
            .root_certs(RootCerts::from(roots))
            .build();
        Ok(Self {
            agent: config().tls_config(tls).build().into(),
        })
    }
}

impl Transport for Https {
    fn get(&self, url: &str, cap: Cap) -> Result<Response, String> {
        let net = |e: &dyn std::fmt::Display| clean(&e.to_string(), false, 200);
        let mut res = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(cap.time))
            .build()
            .call()
            .map_err(|e| net(&e))?;
        let location = res
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut out = Response {
            status: res.status().as_u16(),
            location,
            body: Vec::new(),
        };
        // A redirect has nothing to read.
        if (300..400).contains(&out.status) {
            return Ok(out);
        }
        res.body_mut()
            .as_reader()
            .take(cap.bytes as u64 + 1)
            .read_to_end(&mut out.body)
            .map_err(|e| net(&e))?;
        if out.body.len() > cap.bytes {
            return Err(cap.too_large());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;

    use super::*;

    /// Serves `answer` to one request on 127.0.0.1 over plain HTTP and returns the request.
    fn serve(answer: Vec<u8>) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let n = c.read(&mut request).unwrap();
            c.write_all(&answer).unwrap();
            String::from_utf8_lossy(&request[..n]).into_owned()
        });
        (url, server)
    }

    /// The real agent's settings, but plain HTTP to a server on this computer.
    fn local() -> Https {
        Https {
            agent: config().https_only(false).build().into(),
        }
    }

    fn answer(head: &str, body: &[u8]) -> Vec<u8> {
        let mut a = format!(
            "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        a.extend_from_slice(body);
        a
    }

    const CAP: Cap = Cap {
        bytes: 1 << 10,
        time: Duration::from_secs(30),
    };

    #[test]
    fn a_body_up_to_the_cap_is_read_and_one_byte_more_fails() {
        let (url, server) = serve(answer("200 OK", &[b'a'; 1 << 10]));
        let r = local().get(&url, CAP).unwrap();
        assert_eq!((r.status, r.body.len()), (200, 1 << 10));
        let request = server.join().unwrap().to_lowercase();
        assert!(
            request.contains(&format!(
                "user-agent: workstation-fabric/{}",
                env!("CARGO_PKG_VERSION")
            )),
            "{request}"
        );

        let (url, server) = serve(answer("200 OK", &[b'a'; (1 << 10) + 1]));
        assert_eq!(
            local().get(&url, CAP).unwrap_err(),
            "the answer is larger than 1 KiB"
        );
        server.join().unwrap();
    }

    #[test]
    fn a_redirect_is_returned_with_its_location_and_not_followed() {
        let (url, server) = serve(answer(
            "302 Found\r\nLocation: https://example.com/elsewhere",
            b"",
        ));
        let r = local().get(&url, CAP).unwrap();
        assert_eq!(r.status, 302);
        assert_eq!(r.location.as_deref(), Some("https://example.com/elsewhere"));
        server.join().unwrap();
    }

    /// Nothing may connect to the port: the refusal comes before any connection.
    #[test]
    fn plain_http_is_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let e = Https::new().unwrap().get(&url, CAP).unwrap_err();
        assert!(e.contains("https only"), "{e}");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "no connection was made"
        );
    }
}

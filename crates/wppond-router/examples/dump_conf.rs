//! Print the front-proxy configuration for one http and one https site, so it
//! can be validated with the real nginx binary.
fn main() {
    let routes = vec![
        wppond_router::SiteRoute {
            site_id: 1,
            server_name: "plain.local".into(),
            upstream_host: "127.0.0.1".into(),
            upstream_http_port: 10000,
            leaf_cert_path: "/tmp/none.pem".into(),
            leaf_key_path: "/tmp/none.key".into(),
            localhost_http_port: 10000,
            https: false,
        },
        wppond_router::SiteRoute {
            site_id: 2,
            server_name: "secure.local".into(),
            upstream_host: "127.0.0.1".into(),
            upstream_http_port: 10001,
            leaf_cert_path: std::env::args().nth(1).unwrap_or_default().into(),
            leaf_key_path: std::env::args().nth(2).unwrap_or_default().into(),
            localhost_http_port: 10001,
            https: true,
        },
    ];
    print!("{}", wppond_router::render_router_conf(&routes).unwrap());
}

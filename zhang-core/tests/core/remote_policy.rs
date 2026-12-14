//! Tests for `RemoteHostsPolicy` and `PluginPolicy::remote_hosts` (runs with and without `plugin_runtime`).

use zhang_core::plugin_policy::{parse_remote_hosts, PluginPolicy, RemoteHostsPolicy, REMOTE_HOSTS_ENV};

#[test]
fn remote_hosts_policy_defaults_to_any_public_https_host() {
    let policy = PluginPolicy::default();
    assert_eq!(policy.remote_hosts, RemoteHostsPolicy::Any);
    assert!(!policy.remote_hosts.is_offline());
    assert!(policy.to_string().contains(REMOTE_HOSTS_ENV));
    assert_eq!(PluginPolicy::unrestricted().remote_hosts, RemoteHostsPolicy::Any);
}

#[test]
fn parse_remote_hosts_handles_wildcard_offline_and_allowlists() {
    assert_eq!(parse_remote_hosts("*"), Ok(RemoteHostsPolicy::Any));
    assert_eq!(parse_remote_hosts("github.com, *"), Ok(RemoteHostsPolicy::Any));
    assert_eq!(parse_remote_hosts(""), Ok(RemoteHostsPolicy::None));
    assert_eq!(parse_remote_hosts("  ,  "), Ok(RemoteHostsPolicy::None));
    assert_eq!(parse_remote_hosts("none"), Ok(RemoteHostsPolicy::None));
    assert_eq!(parse_remote_hosts(" NONE "), Ok(RemoteHostsPolicy::None));
    assert!(RemoteHostsPolicy::None.is_offline());

    assert_eq!(
        parse_remote_hosts("GitHub.com, *.GithubUserContent.com ,, "),
        Ok(RemoteHostsPolicy::AllowList(vec![
            "github.com".to_owned(),
            "*.githubusercontent.com".to_owned()
        ]))
    );

    let err = parse_remote_hosts("none,github.com").expect_err("combining none with hosts must fail");
    assert!(err.contains("none"), "{err}");
}

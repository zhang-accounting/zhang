//! Tests for `ZHANG_PLUGIN_REMOTE_HOSTS` parsing inside `zhang-cli::plugin_settings`.

use zhang_core::plugin_policy::{RemoteHostsPolicy, REMOTE_HOSTS_ENV};

use crate::plugin_settings;

fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned())
}

#[test]
fn unset_remote_hosts_defaults_to_any_while_empty_and_none_force_offline() {
    let default = plugin_settings(None, env_from(&[])).expect("default settings");
    assert_eq!(default.policy.remote_hosts, RemoteHostsPolicy::Any);

    for raw in ["", "   ", "none", "NONE"] {
        let settings = plugin_settings(None, env_from(&[(REMOTE_HOSTS_ENV, raw)])).expect("valid offline setting");
        assert_eq!(settings.policy.remote_hosts, RemoteHostsPolicy::None, "raw={:?}", raw);
    }
}

#[test]
fn remote_hosts_allowlist_is_decoupled_from_runtime_allowed_hosts() {
    let settings = plugin_settings(
        None,
        env_from(&[("ZHANG_PLUGIN_ALLOWED_HOSTS", ""), (REMOTE_HOSTS_ENV, "github.com, *.githubusercontent.com")]),
    )
    .expect("valid allowlist");

    assert!(settings.policy.allowed_hosts.is_empty());
    assert_eq!(
        settings.policy.remote_hosts,
        RemoteHostsPolicy::AllowList(vec!["github.com".to_owned(), "*.githubusercontent.com".to_owned()])
    );

    let err = plugin_settings(None, env_from(&[(REMOTE_HOSTS_ENV, "none,github.com")])).expect_err("invalid mix");
    assert!(err.starts_with("ZHANG_PLUGIN_REMOTE_HOSTS: "), "{}", err);
}

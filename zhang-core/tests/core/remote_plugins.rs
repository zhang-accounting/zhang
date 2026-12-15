//! Integration tests for remote HTTPS plugin directives loaded through `Ledger::load_with_policy`.

#[cfg(feature = "plugin_runtime")]
mod runtime {
    use std::sync::Arc;

    use tempfile::tempdir;
    use zhang_ast::error::ErrorKind;
    use zhang_core::clock::Clock;
    use zhang_core::data_source::LocalFileSystemDataSource;
    use zhang_core::data_type::text::ZhangDataType;
    use zhang_core::ledger::Ledger;
    use zhang_core::plugin_policy::{PluginLevel, PluginPolicy, RemoteHostsPolicy, REMOTE_HOSTS_ENV};

    fn load(content: &str, policy: PluginPolicy) -> zhang_core::ZhangResult<Ledger> {
        let dir = tempdir().expect("tempdir");
        std::fs::write(dir.path().join("main.zhang"), content).expect("write main.zhang");
        let source = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));
        Ledger::load_with_policy(dir.path().to_path_buf(), "main.zhang".to_owned(), source, Clock::System, Arc::new(policy))
    }

    #[test]
    fn plugins_off_blocks_remote_directive_before_validation_or_network() {
        let content = r#"
option "features.plugin" "true"
plugin "http://127.0.0.1:9/no-hash.wat"
"#;
        let policy = PluginPolicy {
            level: PluginLevel::Off,
            ..PluginPolicy::default()
        };
        let ledger = load(content, policy).expect("ledger should load with PluginsDisabled error");
        assert!(
            ledger.errors.iter().any(|e| e.error_type == ErrorKind::PluginsDisabled),
            "expected PluginsDisabled, got {:?}",
            ledger.errors
        );
    }

    #[test]
    fn remote_directive_rejects_missing_sha256_and_non_https_schemes() {
        let missing_sha = r#"
option "features.plugin" "true"
plugin "https://example.com/plugin.lua"
"#;
        let err = load(missing_sha, PluginPolicy::default()).err().expect("missing sha256 must fail").to_string();
        assert!(err.contains("sha256"), "{err}");

        for bad_url in [
            "http://example.com/plugin.lua",
            "file:///etc/passwd.lua",
            "s3://bucket/plugin.wasm",
            "https://user:secret@example.com/plugin.lua",
            "https://example.com/plugin.wat",
            "https://example.com/no-extension",
        ] {
            let content = format!("option \"features.plugin\" \"true\"\nplugin \"{bad_url}\"\n  sha256: \"{}\"\n", "a".repeat(64));
            let err = load(&content, PluginPolicy::default())
                .err()
                .unwrap_or_else(|| panic!("{bad_url} must fail"))
                .to_string();
            assert!(!err.contains("secret"), "credentials must not leak in error: {err}");
        }
    }

    #[test]
    fn offline_remote_hosts_rejects_uncached_remote_plugin() {
        let content = format!(
            "option \"features.plugin\" \"true\"\nplugin \"https://example.com/uncached.lua?sig=dontleak\"\n  sha256: \"{}\"\n",
            "b".repeat(64)
        );
        let policy = PluginPolicy {
            remote_hosts: RemoteHostsPolicy::None,
            ..PluginPolicy::default()
        };
        let err = load(&content, policy).err().expect("offline cache miss must fail").to_string();
        assert!(err.contains(REMOTE_HOSTS_ENV), "{err}");
        assert!(!err.contains("dontleak"), "query token leaked: {err}");
    }
}

#[cfg(all(feature = "plugin_runtime", feature = "test_remote_hooks"))]
mod with_hooks {
    use std::path::PathBuf;
    use std::sync::Arc;

    use tempfile::tempdir;
    use zhang_core::clock::Clock;
    use zhang_core::data_source::LocalFileSystemDataSource;
    use zhang_core::data_type::text::ZhangDataType;
    use zhang_core::ledger::Ledger;
    use zhang_core::plugin::remote::test_hooks::{set_thread_hooks, CacheDirOverride, RemoteTestHooks};
    use zhang_core::plugin::remote::{Sha256Digest, REMOTE_CACHE_SUBDIR};
    use zhang_core::plugin_policy::{PluginPolicy, RemoteHostsPolicy};

    #[test]
    fn prebaked_cache_loads_remote_lua_plugin_completely_offline_via_test_hooks() {
        let cache = tempdir().expect("cache dir");
        let ledger_dir = tempdir().expect("ledger dir");
        let script = r#"
local M = { name = "remote-demo", version = "1.0.0", types = { "Router" } }
function M.router(_req)
  return { status = 200, body = "hello from cache" }
end
return M
"#;
        let digest = Sha256Digest::from_bytes(script.as_bytes());
        let remote_dir = cache.path().join(REMOTE_CACHE_SUBDIR);
        std::fs::create_dir_all(&remote_dir).expect("create remote dir");
        std::fs::write(remote_dir.join(format!("{digest}.lua")), script).expect("write cached script");

        let url = "https://releases.example.test/v1/remote-demo.lua";
        let main = format!(
            "option \"features.plugin\" \"true\"\nplugin \"{url}\"\n  sha256: \"SHA256:{}\"\n",
            digest.to_hex().to_uppercase()
        );
        std::fs::write(ledger_dir.path().join("main.zhang"), main).expect("write main.zhang");

        let _guard = set_thread_hooks(RemoteTestHooks {
            cache_dir: Some(CacheDirOverride::Explicit(PathBuf::from(cache.path()))),
            ..RemoteTestHooks::default()
        });

        let policy = PluginPolicy {
            remote_hosts: RemoteHostsPolicy::None,
            ..PluginPolicy::default()
        };
        let source = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));
        let ledger = Ledger::load_with_policy(
            ledger_dir.path().to_path_buf(),
            "main.zhang".to_owned(),
            source,
            Clock::System,
            Arc::new(policy),
        )
        .expect("cached remote plugin must load offline");

        let plugin = ledger.plugins.router("remote-demo").expect("router plugin registered");
        assert_eq!(plugin.module(), url);
        assert_eq!(plugin.script().map(|s| s.name.as_str()), Some(url));
        assert!(ledger.extra_inputs.is_empty(), "remote URL must not be added to local extra_inputs");
    }
}

//! Keeps tests off the live message bus.
//!
//! The live gateway, the live Telegram connector and every test gateway that resolves to the
//! default embedded bus all reach `nats://127.0.0.1:4222`. Core NATS delivers each message to every
//! subscriber, so a test gateway on that port receives the real inbound traffic and its own events
//! reach the live connector. A test that starts or joins a bus therefore gets its own: port 0 asks
//! the gateway to start a private `nats-server` on a kernel-chosen port. The checks here refuse
//! any configuration or environment whose bus is the live one.

use std::fmt;
use std::path::Path;
use std::process::Command;

/// The port the live embedded bus listens on, and the default when a config names none.
pub const LIVE_BUS_PORT: u16 = 4222;

/// The `[bus]` section every test gateway config carries: port 0 starts a private server.
pub const ISOLATED_BUS_SECTION: &str = "[bus]\nembedded_port = 0\n";

/// Variables that override the config's bus. A test process may inherit them from a shell that
/// points at the live bus, so a spawned test process has them removed.
pub const BUS_ENV: [&str; 5] = [
    "SAGE_NATS_URL",
    "SAGE_BUS_MODE",
    "SAGE_EMBEDDED_NATS_PORT",
    "SAGE_EMBEDDED_NATS_HOST",
    "SAGE_NATS_JETSTREAM",
];

/// Why a test bus was refused.
#[derive(Debug, PartialEq, Eq)]
pub struct LiveBusRefusal(String);

impl fmt::Display for LiveBusRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "refusing to run a test against the live bus: {}. Tests get a private bus: set \
             `[bus] embedded_port = 0` in the test config (sage_testkit::bus::ISOLATED_BUS_SECTION)",
            self.0
        )
    }
}

impl std::error::Error for LiveBusRefusal {}

/// Refuses the live port.
///
/// # Errors
///
/// Fails when `port` is [`LIVE_BUS_PORT`].
pub fn check_port(port: u16, what: &str) -> Result<(), LiveBusRefusal> {
    if port == LIVE_BUS_PORT {
        return Err(LiveBusRefusal(format!("{what} is port {LIVE_BUS_PORT}")));
    }
    Ok(())
}

/// Refuses a NATS URL on the live port. A URL with no port means the NATS default, which is the
/// live port.
///
/// # Errors
///
/// Fails when the URL's port is [`LIVE_BUS_PORT`] or absent.
pub fn check_url(url: &str, what: &str) -> Result<(), LiveBusRefusal> {
    let authority = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', '?'])
        .next()
        .unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let port = host_port
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .unwrap_or(LIVE_BUS_PORT);
    check_port(port, &format!("{what} `{url}`"))
}

/// Resolves the bus a gateway config text would use and refuses the live one. A missing `[bus]`
/// section, a missing `embedded_port` and an explicit 4222 all resolve to the live port.
///
/// # Errors
///
/// Fails when the text is not TOML or its bus is the live one.
pub fn check_config_text(text: &str) -> Result<(), LiveBusRefusal> {
    let doc: toml::Table = text
        .parse()
        .map_err(|err| LiveBusRefusal(format!("the config is not TOML ({err})")))?;
    let bus = doc.get("bus").and_then(toml::Value::as_table);
    let mode = bus
        .and_then(|bus| bus.get("mode"))
        .and_then(toml::Value::as_str)
        .unwrap_or("embedded");
    if mode == "external" {
        let url = bus
            .and_then(|bus| bus.get("nats_url"))
            .and_then(toml::Value::as_str);
        return url.map_or(Ok(()), |url| check_url(url, "bus.nats_url"));
    }
    let port = bus
        .and_then(|bus| bus.get("embedded_port"))
        .and_then(toml::Value::as_integer)
        .map_or(Some(LIVE_BUS_PORT), |port| u16::try_from(port).ok())
        .ok_or_else(|| LiveBusRefusal("bus.embedded_port is not a port".to_string()))?;
    check_port(port, "bus.embedded_port (4222 when the config names none)")
}

/// Reads the config file at `path` and panics when its bus is the live one.
///
/// # Panics
///
/// When the file cannot be read or resolves to the live bus.
pub fn assert_isolated_config(path: &Path) {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("read test config {}: {err}", path.display()));
    if let Err(refusal) = check_config_text(&text) {
        panic!("{refusal} (config {})", path.display());
    }
}

/// Removes the bus overrides from a command a test is about to spawn.
pub fn scrub_command(cmd: &mut Command) -> &mut Command {
    for key in BUS_ENV {
        cmd.env_remove(key);
    }
    cmd
}

/// Makes a command a test is about to spawn safe: panics unless `config_path` holds an isolated
/// bus, drops the environment overrides that could point the process back at the live one, and
/// sets `SAGE_CONFIG`. Every spawn of a real gateway or connector goes through this.
///
/// # Panics
///
/// When the config resolves to the live bus.
pub fn isolate<'a>(cmd: &'a mut Command, config_path: &Path) -> &'a mut Command {
    assert_isolated_config(config_path);
    scrub_command(cmd).env("SAGE_CONFIG", config_path)
}

/// A new command for `program`, isolated as [`isolate`] does.
///
/// # Panics
///
/// When the config resolves to the live bus.
pub fn isolated_command(program: impl AsRef<std::ffi::OsStr>, config_path: &Path) -> Command {
    let mut cmd = Command::new(program);
    isolate(&mut cmd, config_path);
    cmd
}

/// A URL on a port nothing listens on: the kernel picks the port, then the socket is closed.
/// For tests that need a bus URL to hand a command and never reach a server.
///
/// # Panics
///
/// When the OS cannot bind a loopback socket.
#[must_use]
pub fn unused_bus_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind port 0");
    let port = listener.local_addr().expect("local addr").port();
    format!("nats://127.0.0.1:{port}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_with_no_bus_section_is_the_live_bus() {
        let refusal = check_config_text("[paths]\ndata_dir = \"/x\"\n").expect_err("live");
        assert!(refusal.to_string().contains("4222"), "{refusal}");
    }

    #[test]
    fn a_bus_section_with_no_port_or_the_live_port_is_refused() {
        assert!(check_config_text("[bus]\njetstream = true\n").is_err());
        assert!(check_config_text("[bus]\nembedded_port = 4222\n").is_err());
        assert!(check_config_text("[bus]\nmode = \"embedded\"\nembedded_port = 4222\n").is_err());
    }

    #[test]
    fn port_zero_and_other_ports_pass() {
        assert!(check_config_text(ISOLATED_BUS_SECTION).is_ok());
        assert!(check_config_text("[bus]\nembedded_port = 41999\n").is_ok());
    }

    #[test]
    fn an_out_of_range_port_is_refused_not_ignored() {
        assert!(check_config_text("[bus]\nembedded_port = 70000\n").is_err());
        assert!(check_config_text("[bus]\nembedded_port = -1\n").is_err());
    }

    #[test]
    fn an_external_bus_is_refused_on_the_live_url_in_every_spelling() {
        for url in [
            "nats://127.0.0.1:4222",
            "nats://localhost",
            "nats://user:pw@10.0.0.2:4222/",
            "127.0.0.1:4222",
        ] {
            let text = format!("[bus]\nmode = \"external\"\nnats_url = \"{url}\"\n");
            assert!(check_config_text(&text).is_err(), "{url}");
        }
        let ok = "[bus]\nmode = \"external\"\nnats_url = \"nats://127.0.0.1:41999\"\n";
        assert!(check_config_text(ok).is_ok());
    }

    #[test]
    fn a_config_that_is_not_toml_is_refused() {
        assert!(check_config_text("[bus\n").is_err());
    }

    #[test]
    fn the_command_has_the_bus_overrides_removed_and_the_config_set() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, ISOLATED_BUS_SECTION).expect("write");
        let mut cmd = isolated_command("true", &path);
        cmd.env("SAGE_NATS_URL", "nats://127.0.0.1:4222");
        scrub_command(&mut cmd);
        let envs: Vec<_> = cmd.get_envs().collect();
        for key in BUS_ENV {
            assert!(
                envs.iter().any(|(k, v)| *k == key && v.is_none()),
                "{key} is removed"
            );
        }
        assert!(envs
            .iter()
            .any(|(k, v)| *k == "SAGE_CONFIG" && *v == Some(path.as_os_str())));
    }

    #[test]
    #[should_panic(expected = "refusing to run a test against the live bus")]
    fn spawning_on_a_live_config_panics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[gateway]\naddr = \"127.0.0.1:0\"\n").expect("write");
        let _ = isolated_command("true", &path);
    }

    #[test]
    fn the_unused_url_is_never_the_live_port() {
        assert!(check_url(&unused_bus_url(), "url").is_ok());
    }
}

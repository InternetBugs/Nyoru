//! Single-use loopback servers with per-test host keys. Never executes a real command.
use std::sync::{Arc, mpsc};
use std::time::Duration;

use nyoru_ssh::{Auth, Config, connect, exec, probe};
use russh::keys::{Algorithm, HashAlg, PrivateKey, ssh_key::LineEnding};
use russh::server::{self, Session};
use russh::{Channel, ChannelId, Error, Pty};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
enum Event {
    Login,
    Key(String),
    Pty(String, u32, u32),
    Shell,
    Input(Vec<u8>),
    Resize(u32, u32),
    Exec,
}

struct Mock(mpsc::Sender<Event>);

fn key() -> PrivateKey {
    PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()
}

async fn mock() -> (Config, JoinHandle<Vec<Event>>) {
    mock_with_window(server::Config::default().window_size).await
}

async fn mock_with_window(window_size: u32) -> (Config, JoinHandle<Vec<Event>>) {
    let host_key = key();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let config = Config {
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        user: "demo".into(),
        fingerprint: host_key
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string(),
        auth: Auth::Password("fixture-only".into()),
        cols: 120,
        rows: 40,
    };
    let server = tokio::spawn(async move {
        let server_config = server::Config {
            keys: vec![host_key],
            window_size,
            auth_rejection_time: Duration::ZERO,
            auth_rejection_time_initial: Some(Duration::ZERO),
            ..Default::default()
        };
        let (socket, _) = listener.accept().await.unwrap();
        drop(listener);
        let (tx, rx) = mpsc::channel();
        let (_handle, session) = server::start_stream(Arc::new(server_config), socket, Mock(tx))
            .await
            .unwrap();
        // The probe and rejected pins deliberately disconnect during key exchange.
        let _ = session.await;
        rx.try_iter().collect()
    });
    (config, server)
}

async fn observed(server: JoinHandle<Vec<Event>>) -> Vec<Event> {
    timeout(WAIT, server).await.unwrap().unwrap()
}

impl server::Handler for Mock {
    type Error = Error;

    async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Error> {
        self.0.send(Event::Login).unwrap();
        Ok(server::Auth::reject())
    }

    async fn auth_password(&mut self, user: &str, secret: &str) -> Result<server::Auth, Error> {
        self.0.send(Event::Login).unwrap();
        Ok(if user == "demo" && secret == "fixture-only" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        _: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Error> {
        self.0
            .send(Event::Key(
                key.public_key.fingerprint(HashAlg::Sha256).to_string(),
            ))
            .unwrap();
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        id: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Error> {
        self.0.send(Event::Pty(term.into(), cols, rows)).unwrap();
        if cols == 1 {
            return session.channel_failure(id);
        }
        session.channel_success(id)
    }

    async fn shell_request(&mut self, id: ChannelId, session: &mut Session) -> Result<(), Error> {
        self.0.send(Event::Shell).unwrap();
        session.data(id, "ready")?;
        session.channel_success(id)
    }

    async fn window_change_request(
        &mut self,
        id: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        session: &mut Session,
    ) -> Result<(), Error> {
        self.0.send(Event::Resize(cols, rows)).unwrap();
        session.extended_data(id, 1, "resized")
    }

    async fn data(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Error> {
        self.0.send(Event::Input(data.to_vec())).unwrap();
        if data == b"part" {
            // Hold the window adjustment until the pending client write expires.
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(6)).await;
            tokio::time::resume();
        }
        session.data(id, data.to_vec())?;
        if data == b"exit" {
            session.eof(id)?;
            session.close(id)?;
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Error> {
        self.0.send(Event::Exec).unwrap();
        if command == b"reject" {
            return session.channel_failure(id);
        }
        session.channel_success(id)?;
        match command {
            b"both" => {
                session.data(id, vec![0xe4, 0xb8])?;
                session.extended_data(id, 1, "warning")?;
                session.data(id, vec![0xad])?;
                session.eof(id)?;
                session.exit_status_request(id, 7)?;
            }
            b"large" => {
                for _ in 0..64 {
                    session.data(id, vec![0; 16384])?;
                }
                session.extended_data(id, 1, "!")?;
            }
            b"stall" => {
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(31)).await;
                tokio::time::resume();
                return Ok(());
            }
            _ => session.data(id, "done")?,
        }
        session.close(id)
    }
}

#[tokio::test]
async fn probe_never_logs_in() {
    let (cfg, server) = mock().await;
    assert_eq!(probe(&cfg.host, cfg.port).await.unwrap(), cfg.fingerprint);
    assert!(observed(server).await.is_empty());
}

#[tokio::test]
async fn malformed_and_non_sha256_pins_are_rejected_locally() {
    for pin in [
        String::new(),
        "SHA256:abc".into(),
        key().public_key().fingerprint(HashAlg::Sha512).to_string(),
    ] {
        let (mut cfg, server) = mock().await;
        cfg.fingerprint = pin;
        let error = connect(cfg).await.err().unwrap();
        assert!(error.to_string().contains("SHA256"));
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }
}

#[tokio::test]
async fn authentication_errors_exclude_all_credentials() {
    let (mut cfg, server) = mock().await;
    cfg.auth = Auth::Password("fixture-rejected".into());
    let error = connect(cfg).await.err().unwrap();
    assert!(!format!("{error:?}").contains("fixture-"));
    assert_eq!(observed(server).await, [Event::Login]);

    let (mut cfg, server) = mock().await;
    cfg.auth = Auth::PrivateKey {
        pem: "fixture-invalid-pem".into(),
        passphrase: Some("fixture-invalid-phrase".into()),
        certificate: None,
    };
    let error = exec(cfg, "fixture-command").await.err().unwrap();
    assert!(!format!("{error:?}").contains("fixture-"));
    assert!(observed(server).await.is_empty());
}

#[tokio::test]
async fn local_close_discards_pending_output_and_is_idempotent() {
    let (cfg, server) = mock().await;
    let mut shell = connect(cfg).await.unwrap();
    shell.close().await.unwrap();
    shell.close().await.unwrap();
    assert!(shell.write(b"late").await.is_err());
    assert!(shell.resize(50, 20).await.is_err());
    assert_eq!(shell.recv().await, None);
    assert_eq!(
        observed(server).await,
        [
            Event::Login,
            Event::Pty("xterm-256color".into(), 120, 40),
            Event::Shell
        ]
    );
}

#[tokio::test]
async fn mismatched_pin_stops_shell_and_exec_before_authentication() {
    let wrong = key().public_key().fingerprint(HashAlg::Sha256).to_string();
    let (mut cfg, server) = mock().await;
    cfg.fingerprint = wrong.clone();
    let err = connect(cfg).await.err().unwrap();
    assert!(err.to_string().contains("指纹不匹配"));
    assert!(observed(server).await.is_empty());
    let (mut cfg, server) = mock().await;
    cfg.fingerprint = wrong;
    assert!(exec(cfg, "both").await.is_err());
    assert!(observed(server).await.is_empty());
}

#[tokio::test]
async fn pty_survives_cancelled_read_and_multiple_writes() {
    let (cfg, server) = mock().await;
    let mut shell = connect(cfg).await.unwrap();
    let input = &[27, 91, 65, 255, 0, 13];
    timeout(WAIT, async {
        assert_eq!(shell.recv().await.unwrap(), b"ready");
        assert!(
            timeout(Duration::from_millis(5), shell.recv())
                .await
                .is_err()
        );
        shell.write(input).await.unwrap();
        assert_eq!(shell.recv().await.unwrap(), input);
        shell.resize(95, 29).await.unwrap();
        assert_eq!(shell.recv().await.unwrap(), b"resized");
        shell.write(b"exit").await.unwrap();
        assert_eq!(shell.recv().await.unwrap(), b"exit");
        assert_eq!(shell.recv().await, None);
        assert!(shell.write(b"late").await.is_err());
        shell.close().await.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(
        observed(server).await,
        [
            Event::Login,
            Event::Pty("xterm-256color".into(), 120, 40),
            Event::Shell,
            Event::Input(input.to_vec()),
            Event::Resize(95, 29),
            Event::Input(b"exit".to_vec()),
        ]
    );
}

#[tokio::test]
async fn pty_rejection_does_not_start_a_shell() {
    let (mut cfg, server) = mock().await;
    cfg.cols = 1;
    assert!(connect(cfg).await.is_err());
    assert_eq!(
        observed(server).await,
        [Event::Login, Event::Pty("xterm-256color".into(), 1, 40)]
    );
}

#[tokio::test]
async fn timed_out_write_does_not_resend_or_finish_partial_input() {
    let (cfg, server) = mock_with_window(4).await;
    let mut shell = connect(cfg).await.unwrap();
    assert_eq!(shell.recv().await.unwrap(), b"ready");
    let error = shell.write(b"partial").await.unwrap_err();
    assert!(error.to_string().contains("结果未知"));
    assert_eq!(timeout(WAIT, shell.recv()).await.unwrap().unwrap(), b"part");
    shell.close().await.unwrap();
    assert_eq!(
        observed(server).await,
        [
            Event::Login,
            Event::Pty("xterm-256color".into(), 120, 40),
            Event::Shell,
            Event::Input(b"part".to_vec()),
        ]
    );
}

#[tokio::test]
async fn exec_assembles_split_utf8_and_status_after_eof() {
    let (cfg, server) = mock().await;
    let result = exec(cfg, "both").await.unwrap();
    assert_eq!(result.stdout, "中");
    assert_eq!(result.stderr, "warning");
    assert_eq!(result.exit_code, Some(7));
    assert_eq!(observed(server).await, [Event::Login, Event::Exec]);
}

#[tokio::test]
async fn exec_rejection_overflow_and_timeout_do_not_replay() {
    for (command, reason) in [("reject", "拒绝"), ("large", "超限"), ("stall", "超时")] {
        let (cfg, server) = mock().await;
        let error = exec(cfg, command).await.err().unwrap();
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(observed(server).await, [Event::Login, Event::Exec]);
    }
}

#[tokio::test]
async fn generated_login_key_and_connection_stages() {
    use nyoru_ssh::{ConnectOutcome, ConnectionStage, connect_with_progress, keys::LoginKey};
    let (mut cfg, server) = mock().await;
    let key = LoginKey::generate().unwrap();
    cfg.auth = Auth::PrivateKey {
        pem: key.private.to_string(),
        passphrase: None,
        certificate: None,
    };
    let mut stages = Vec::new();
    let result = connect_with_progress(vec![cfg], |step| stages.push(step))
        .await
        .unwrap();
    assert!(matches!(result, ConnectOutcome::Connected(_)));
    assert_eq!(
        stages,
        [
            ConnectionStage::Handshake,
            ConnectionStage::Authenticate,
            ConnectionStage::Terminal
        ]
    );
    drop(result);
    assert!(
        observed(server)
            .await
            .contains(&Event::Key(key.fingerprint))
    );
}

#[tokio::test]
async fn encrypted_in_memory_key_and_missing_exit_status() {
    let (mut cfg, server) = mock().await;
    let client = key();
    let expected = client.public_key().fingerprint(HashAlg::Sha256).to_string();
    let encrypted = client.encrypt(&mut rand::rng(), "fixture-phrase").unwrap();
    cfg.auth = Auth::PrivateKey {
        pem: encrypted.to_openssh(LineEnding::LF).unwrap().to_string(),
        passphrase: Some("fixture-phrase".into()),
        certificate: None,
    };
    let result = exec(cfg, "unknown").await.unwrap();
    assert_eq!(result.stdout, "done");
    assert_eq!(result.exit_code, None);
    assert_eq!(observed(server).await, [Event::Key(expected), Event::Exec]);
}

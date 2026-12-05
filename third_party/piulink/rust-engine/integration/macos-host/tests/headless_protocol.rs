//! Black-box protocol smoke test for the macOS Rust Host, without a desktop.
//! Run from macos-host with `cargo test --locked --test headless_protocol`.
#![cfg(target_os = "macos")]

use aes_gcm::aes::{
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit},
    Aes128,
};
use rsa::{
    pkcs1::DecodeRsaPrivateKey,
    pkcs1v15::{Signature, SigningKey, VerifyingKey},
    pkcs8::{DecodePrivateKey, DecodePublicKey},
    signature::{SignatureEncoding, Signer, Verifier},
    RsaPrivateKey, RsaPublicKey,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{ring, verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms},
    pki_types::{CertificateDer, ServerName, UnixTime},
    ClientConfig, ClientConnection, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    StreamOwned,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use x509_parser::parse_x509_certificate;

const CLIENT_ID: &str = "macos-headless-fixture";
const TIMEOUT: Duration = Duration::from_secs(8);

struct Host {
    child: Child,
    lines: mpsc::Receiver<String>,
    port: u16,
    id: Uuid,
}

impl Host {
    fn start(root: &Path, file_transfer: bool) -> Self {
        let capture = root.join("fixture-capture");
        fs::write(&capture, concat!(
            "#!/bin/sh\ncase \"$1\" in\n",
            "--encoder-capabilities) printf 'h264\\n';;\n",
            "--list-displays) printf '%s\\n' '[{\"id\":7,\"width\":1280,\"height\":720,\"main\":true}]';;\n",
            "*) exit 1;;\nesac\n",
        )).unwrap();
        fs::set_permissions(&capture, fs::Permissions::from_mode(0o700)).unwrap();
        let port = fresh_game_port();
        let executable = option_env!("CARGO_BIN_EXE_piulink-stream-host")
            .or(option_env!("CARGO_BIN_EXE_PiuLinkHost"))
            .expect("a macOS Host executable is built for this fixture");
        let mut command = Command::new(executable);
        command
            .args(["--bind", "127.0.0.1", "--name", "Headless protocol fixture"])
            .arg("--port")
            .arg(port.to_string())
            .arg("--capture")
            .arg(&capture)
            .arg("--profile")
            .arg(root.join("host"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if file_transfer {
            command.arg("--file-inbox").arg(root.join("inbox"));
        }
        let mut child = command.spawn().unwrap();
        let output = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let mut host = Self {
            child,
            lines,
            port,
            id: Uuid::nil(),
        };
        let identity = host.line("Host identity ");
        host.id = identity["Host identity ".len()..].parse().unwrap();
        assert!(!host.id.is_nil());
        host.line(&format!("Host ready: 127.0.0.1:{port}"));
        host
    }

    fn line(&self, prefix: &str) -> String {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("Host did not send {prefix:?}: {error}"));
            if line.starts_with(prefix) {
                return line;
            }
        }
    }

    fn send(&mut self, command: &str) {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{command}").unwrap();
        input.flush().unwrap();
    }

    fn devices(&mut self, command: &str) -> Value {
        let request = Uuid::new_v4();
        let (verb, rest) = command.split_once(' ').unwrap_or((command, ""));
        self.send(format!("{verb} {request} {rest}").trim_end());
        let prefix = format!("Device reply {request} ");
        let response: Value = serde_json::from_str(&self.line(&prefix)[prefix.len()..]).unwrap();
        assert_eq!(response["ok"], true);
        response["devices"].clone()
    }

    fn diagnostics(&mut self, args: &str) -> Value {
        let request = Uuid::new_v4();
        self.send(format!("diagnostics {request} {args}").trim_end());
        let prefix = format!("Diagnostics reply {request} ");
        serde_json::from_str(&self.line(&prefix)[prefix.len()..]).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(mut input) = self.child.stdin.take() {
            let _ = writeln!(input, "quit").and_then(|()| input.flush());
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn fresh_game_port() -> u16 {
    for _ in 0..50 {
        let address = Ipv4Addr::LOCALHOST;
        // Stay below macOS's default ephemeral range. A concurrent outbound
        // localhost connection could otherwise take one of the Host ports
        // between this probe and the child binding it.
        let port = 32_768 + rand::random::<u16>() % 12_000;
        if let (Ok(_http), Ok(_tls), Ok(_companion), Ok(_file)) = (
            TcpListener::bind((address, port)),
            TcpListener::bind((address, port - 5)),
            TcpListener::bind((address, port + 22)),
            TcpListener::bind((address, port + 23)),
        ) {
            return port;
        }
    }
    panic!("Could not select fresh isolated GameStream ports")
}

fn socket(port: u16) -> TcpStream {
    let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    socket
}

fn request(mut stream: impl Read + Write, wire: &str) -> io::Result<String> {
    stream.write_all(wire.as_bytes())?;
    stream.flush()?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

fn get(stream: impl Read + Write, path: &str) -> io::Result<String> {
    request(
        stream,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n"),
    )
}

fn body(response: &str) -> &str {
    response.split_once("\r\n\r\n").unwrap().1
}

fn field<'a>(xml: &'a str, tag: &str) -> &'a str {
    xml.split_once(&format!("<{tag}>"))
        .unwrap()
        .1
        .split_once(&format!("</{tag}>"))
        .unwrap()
        .0
}

fn assert_game_status(response: &str, status: u16) {
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(body(response).contains(&format!("<root status_code=\"{status}\">")));
}

struct Client {
    pem: Vec<u8>,
    cert: CertificateDer<'static>,
    key_file: PathBuf,
}

impl Client {
    fn create(root: &Path, name: &str) -> Self {
        let cert_file = root.join(format!("{name}.pem"));
        let key_file = root.join(format!("{name}-key.pem"));
        let settings = root.join("client.cnf");
        fs::write(
            &settings,
            concat!(
                "[req]\ndistinguished_name=subject\nx509_extensions=extensions\n",
                "[subject]\n[extensions]\nbasicConstraints=critical,CA:FALSE\n",
                "keyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n",
            ),
        )
        .unwrap();
        assert!(Command::new("/usr/bin/openssl")
            .args(["req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj"])
            .arg(format!("/CN={name}"))
            .arg("-config")
            .arg(settings)
            .arg("-out")
            .arg(&cert_file)
            .arg("-keyout")
            .arg(&key_file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success());
        let pem = fs::read(cert_file).unwrap();
        let cert = rustls_pemfile::certs(&mut pem.as_slice())
            .next()
            .unwrap()
            .unwrap();
        Self {
            pem,
            cert,
            key_file,
        }
    }

    fn configuration(&self, host_cert: CertificateDer<'static>) -> Arc<ClientConfig> {
        let provider = Arc::new(ring::default_provider());
        let pin = Pin(host_cert, provider.signature_verification_algorithms);
        let pem = fs::read(&self.key_file).unwrap();
        let key = rustls_pemfile::private_key(&mut pem.as_slice())
            .unwrap()
            .unwrap();
        Arc::new(
            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(pin))
                .with_client_auth_cert(vec![self.cert.clone()], key)
                .unwrap(),
        )
    }
}

#[derive(Debug)]
struct Pin(CertificateDer<'static>, WebPkiSupportedAlgorithms);

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if self.0.as_ref() == cert.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, signed, &self.1)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, signed, &self.1)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.supported_schemes()
    }
}

fn tls(config: &Arc<ClientConfig>, port: u16) -> StreamOwned<ClientConnection, TcpStream> {
    let connection =
        ClientConnection::new(config.clone(), "localhost".try_into().unwrap()).unwrap();
    StreamOwned::new(connection, socket(port))
}

fn pair(host: &mut Host, client: &Client) -> CertificateDer<'static> {
    let port = host.port;
    let salt = [0x32; 16];
    let pin = "0482";
    let begin = format!(
        "/pair?uniqueid={CLIENT_ID}&phrase=getservercert&salt={}&clientcert={}",
        hex::encode(salt),
        hex::encode(&client.pem)
    );
    let worker = thread::spawn(move || get(socket(port), &begin).unwrap());
    let notice = host.line("Pairing request ");
    let nonce = notice["Pairing request ".len()..]
        .split_once('.')
        .unwrap()
        .0;
    host.send(&format!("{} {pin}", Uuid::new_v4()));
    host.line("Pairing PIN rejected: ");
    host.send(&format!("{nonce} {pin}"));
    let initial = worker.join().unwrap();
    assert_game_status(&initial, 200);
    let pem = hex::decode(field(body(&initial), "plaincert")).unwrap();
    let cert = rustls_pemfile::certs(&mut pem.as_slice())
        .next()
        .unwrap()
        .unwrap();
    let (_, host_cert) = parse_x509_certificate(cert.as_ref()).unwrap();
    let (_, client_cert) = parse_x509_certificate(client.cert.as_ref()).unwrap();

    // Exercise both proofs as a client, without calling the Host's pairing implementation.
    let key = Sha256::new()
        .chain_update(salt)
        .chain_update(pin)
        .finalize();
    let aes = Aes128::new_from_slice(&key[..16]).unwrap();
    let challenge = [0x71; 16];
    let mut encrypted = challenge;
    aes.encrypt_block((&mut encrypted).into());
    let next = |name, bytes: &[u8]| {
        let path = format!("/pair?uniqueid={CLIENT_ID}&{name}={}", hex::encode(bytes));
        let response = get(socket(port), &path).unwrap();
        assert_game_status(&response, 200);
        response
    };
    let response = next("clientchallenge", &encrypted);
    let mut answer = hex::decode(field(body(&response), "challengeresponse")).unwrap();
    assert_eq!(answer.len(), 48);
    for block in answer.chunks_exact_mut(16) {
        aes.decrypt_block(block.into());
    }
    let client_secret = [0x94; 16];
    let mut proof: [u8; 32] = Sha256::new()
        .chain_update(&answer[32..])
        .chain_update(client_cert.signature_value.data.as_ref())
        .chain_update(client_secret)
        .finalize()
        .into();
    for block in proof.chunks_exact_mut(16) {
        aes.encrypt_block(block.into());
    }
    let response = next("serverchallengeresp", &proof);
    let secret = hex::decode(field(body(&response), "pairingsecret")).unwrap();
    let (host_secret, host_signature) = secret.split_at(16);
    let host_public_key = RsaPublicKey::from_public_key_der(host_cert.public_key().raw).unwrap();
    VerifyingKey::<Sha256>::new(host_public_key)
        .verify(host_secret, &Signature::try_from(host_signature).unwrap())
        .unwrap();
    let expected_proof = Sha256::new()
        .chain_update(challenge)
        .chain_update(host_cert.signature_value.data.as_ref())
        .chain_update(host_secret)
        .finalize();
    assert_eq!(&answer[..32], expected_proof.as_slice());

    let pem = fs::read_to_string(&client.key_file).unwrap();
    let key = RsaPrivateKey::from_pkcs8_pem(&pem)
        .or_else(|_| RsaPrivateKey::from_pkcs1_pem(&pem))
        .unwrap();
    let signature = SigningKey::<Sha256>::new(key).sign(&client_secret);
    let signed = [client_secret.as_slice(), signature.to_bytes().as_ref()].concat();
    let response = next("clientpairingsecret", &signed);
    assert_eq!(field(body(&response), "paired"), "1");
    cert
}

fn post_companion(
    config: &Arc<ClientConfig>,
    port: u16,
    path: &str,
    json: Value,
    status: u16,
) -> Value {
    let data = json.to_string();
    let wire = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{data}",
        data.len()
    );
    let result = request(tls(config, port), &wire).unwrap();
    assert!(
        result.starts_with(&format!("HTTP/1.1 {status} ")),
        "{result}"
    );
    serde_json::from_str(body(&result)).unwrap()
}

#[test]
fn headless_discovery_pin_pairing_applist_and_session_admission() {
    let root = tempfile::tempdir().unwrap();
    let mut host = Host::start(root.path(), false);
    let port = host.port;
    let discovery_path = format!("/serverinfo?uniqueid={CLIENT_ID}");
    let info = get(socket(port), &discovery_path).unwrap();
    assert_game_status(&info, 200);
    assert_eq!(field(body(&info), "uniqueid"), host.id.to_string());
    assert_eq!(
        host.diagnostics("")["listeners"],
        json!({"http":port,"https":port-5,"companion":port+22,"fileTransfer":null,"tunnelCompanion":null})
    );
    assert_eq!(field(body(&info), "hostname"), "Headless protocol fixture");
    assert_eq!(field(body(&info), "HttpsPort"), (port - 5).to_string());
    assert_eq!(field(body(&info), "PairStatus"), "0");
    assert_game_status(&get(socket(port), "/applist").unwrap(), 403);
    assert_eq!(host.devices("devices"), json!([]));

    let client = Client::create(root.path(), "Headless fixture");
    let host_cert = pair(&mut host, &client);
    let config = client.configuration(host_cert.clone());
    let paired = get(
        tls(&config, port - 5),
        &format!("/pair?uniqueid={CLIENT_ID}&phrase=pairchallenge"),
    )
    .unwrap();
    assert_game_status(&paired, 200);
    assert_eq!(field(body(&paired), "paired"), "1");
    let apps = get(tls(&config, port - 5), "/applist").unwrap();
    assert_game_status(&apps, 200);
    assert_eq!(field(body(&apps), "AppTitle"), "Desktop");
    let info = get(tls(&config, port - 5), &discovery_path).unwrap();
    assert_eq!(field(body(&info), "PairStatus"), "1");

    let stranger = Client::create(root.path(), "Unpaired fixture").configuration(host_cert);
    assert!(get(tls(&stranger, port - 5), "/applist").is_err());
    let lease = Uuid::new_v4();
    let companion = port + 22;
    let response = post_companion(
        &config,
        companion,
        "/v1/displays/select",
        json!({"requestId":lease.to_string(),"deviceId":"macos:7","exclusive":false}),
        200,
    );
    assert_eq!(
        response,
        json!({"status":"ready","requestId":lease.to_string()})
    );
    let list = post_companion(
        &config,
        companion,
        "/v1/displays/session",
        json!({"sessionId":lease.to_string(),"action":"list"}),
        403,
    );
    assert_eq!(list, json!({"error":"session_required"}));
    let invalid_launch = get(
        tls(&config, port - 5),
        &format!("/launch?appid=1&piulinkprepared={}", Uuid::new_v4()),
    )
    .unwrap();
    assert_game_status(&invalid_launch, 403);
    assert_eq!(field(body(&invalid_launch), "gamesession"), "0");
    let stale = post_companion(
        &config,
        companion,
        "/v1/displays/lease",
        json!({"requestId":Uuid::new_v4().to_string(),"action":"abort"}),
        409,
    );
    assert_eq!(stale, json!({"status":"conflict"}));
    let aborted = post_companion(
        &config,
        companion,
        "/v1/displays/lease",
        json!({"requestId":lease.to_string(),"action":"abort"}),
        200,
    );
    assert_eq!(aborted, json!({"status":"accepted"}));
    // Repeating a successful abort stays idempotent.
    let repeated = post_companion(
        &config,
        companion,
        "/v1/displays/lease",
        json!({"requestId":lease.to_string(),"action":"abort"}),
        200,
    );
    assert_eq!(repeated, json!({"status":"accepted"}));

    let devices = host.devices("devices");
    assert_eq!(devices.as_array().unwrap().len(), 1);
    assert_eq!(devices[0]["enabled"], true);
    let device = devices[0]["id"].as_str().unwrap();
    assert_eq!(host.devices(&format!("unpair {device}")), json!([]));
    assert!(get(tls(&config, port - 5), "/applist").is_err());
    assert_game_status(&get(socket(port), &discovery_path).unwrap(), 200);
}

#[test]
fn diagnostics_report_the_bound_host_identity_and_optional_listener() {
    let root = tempfile::tempdir().unwrap();
    let mut host = Host::start(root.path(), true);
    assert_eq!(
        host.diagnostics("unexpected"),
        json!({"ok":false,"error":"invalid_request"})
    );
    let status = host.diagnostics("");
    assert_eq!(status["ok"], true);
    assert_eq!(status["hostId"], host.id.to_string());
    assert_eq!(status["listeners"]["fileTransfer"], host.port + 23);
    assert_eq!(
        socket(host.port + 23).peer_addr().unwrap().port(),
        host.port + 23
    );
    let info = get(socket(host.port), "/serverinfo").unwrap();
    assert_eq!(field(body(&info), "uniqueid"), host.id.to_string());
    let features = &status["features"];
    for feature in [
        "discovery",
        "deviceAccess",
        "clipboard",
        "microphone",
        "virtualDisplays",
        "hevc",
    ] {
        assert_eq!(features[feature], false, "{feature}");
    }
    assert!(features["gamepad"].is_boolean());
    assert!(features["inputAllowed"].is_boolean());
}

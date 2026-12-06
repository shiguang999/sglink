// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink` command line: identity, invite tickets.
//!
//! Usage:
//!   sglink identity <seed-file>
//!   sglink issue <seed-file> <peer-device-id-hex> <scope> <ttl-seconds> [label]
//!   sglink verify <host-public-key-hex> <peer-device-id-hex> <ticket-cbor-file>

use std::process::ExitCode;

use sglink_cli::*;
use sglink_identity::DeviceId;

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  sglink identity <seed-file>\n  sglink issue <seed-file> <peer-id-hex> <scope> <ttl-seconds> [label]\n  sglink verify <host-pubkey-hex> <peer-id-hex> <ticket-file>\n  sglink register <control-url> <seed-file> [name]\n  sglink submit-ticket <control-url> <ticket-file>\n  sglink revoke-ticket <control-url> <ticket-id>\n  sglink audit <control-url> [limit]\n  sglink ticket-status <control-url> <ticket-id>\n\nscope: view,control,files,clipboard,audio (comma separated) or full"
    );
    ExitCode::from(2)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let Some(command) = args.get(1).map(String::as_str) else {
        return usage();
    };

    let result = match command {
        "identity" => {
            let Some(path) = args.get(2) else {
                return usage();
            };
            let key = load_or_create_key(std::path::Path::new(path));
            key.map(|key| {
                println!("device_id: {}", key.device_id().to_hex());
                println!(
                    "public_key: {}",
                    data_encoding::HEXLOWER.encode(&key.public_key_bytes())
                );
            })
        }
        "issue" => {
            if args.len() < 6 {
                return usage();
            }
            let key = load_or_create_key(std::path::Path::new(&args[2]));
            let peer = DeviceId::from_hex(&args[3]);
            let scope = parse_scope(&args[4]);
            let ttl: u64 = args[5].parse().unwrap_or(600);
            let label = args.get(6).cloned().unwrap_or_else(|| "invite".to_string());
            key.and_then(|_| Ok(())).and_then(|_| {
                let key = load_or_create_key(std::path::Path::new(&args[2]))?;
                let peer = peer.map_err(|e| sglink_cli::CliError::Input(e.to_string()))?;
                let ticket = issue_ticket(&key, peer, scope, ttl, &label, now())?;
                let cbor = encode_ticket(&ticket)?;
                std::fs::write("ticket.cbor", &cbor)?;
                println!(
                    "issued: {}",
                    data_encoding::HEXLOWER.encode(&ticket.body.ticket_id)
                );
                println!("scope: {}", scope_names(&ticket.body.scope));
                println!("expires_at: {}", ticket.body.expires_at);
                println!("ticket_file: ticket.cbor ({} bytes)", cbor.len());
                Ok(())
            })
        }
        "verify" => {
            if args.len() < 5 {
                return usage();
            }
            let host_key = load_public_key(&args[2]);
            let ticket = std::fs::read(&args[4]).map_err(sglink_cli::CliError::Io);
            host_key.and_then(|host_key| {
                let ticket = ticket?;
                let peer = DeviceId::from_hex(&args[3])
                    .map_err(|e| sglink_cli::CliError::Input(e.to_string()))?;
                let ticket = decode_ticket(&ticket)?;
                let grant = verify_ticket(host_key, peer, &ticket, now())?;
                println!(
                    "verified: scope={} peer={}",
                    scope_names(&grant.scope),
                    peer.to_hex()
                );
                Ok(())
            })
        }
        "register" => {
            if args.len() < 4 {
                return usage();
            }
            let key = load_or_create_key(std::path::Path::new(&args[3]));
            let name = args
                .get(4)
                .cloned()
                .unwrap_or_else(|| "sglink-device".to_string());
            key.and_then(|key| {
                let record = register_device(&args[2], &key, &name)?;
                println!("registered: {record}");
                Ok(())
            })
        }
        "submit-ticket" => {
            if args.len() < 4 {
                return usage();
            }
            let cbor = std::fs::read(&args[3]).map_err(sglink_cli::CliError::Io);
            cbor.and_then(|cbor| {
                let record = submit_ticket_to_control(&args[2], &cbor)?;
                println!("recorded: {record}");
                Ok(())
            })
        }
        "revoke-ticket" => {
            if args.len() < 4 {
                return usage();
            }
            let result = revoke_ticket_on_control(&args[2], &args[3]);
            result.map(|value| println!("revoked: {value}"))
        }
        "ticket-status" => {
            if args.len() < 4 {
                return usage();
            }
            let record = fetch_ticket(&args[2], &args[3]);
            record.map(|value| println!("{value}"))
        }
        "audit" => {
            if args.len() < 3 {
                return usage();
            }
            let limit = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(20);
            let entries = fetch_audit(&args[2], limit);
            entries.map(|value| println!("{value}"))
        }
        _ => return usage(),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn load_public_key(hex: &str) -> Result<[u8; 32], sglink_cli::CliError> {
    let bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(hex.as_bytes())
        .map_err(|_| sglink_cli::CliError::Input("invalid host public key".into()))?;
    bytes
        .try_into()
        .map_err(|_| sglink_cli::CliError::Input("host public key must be 32 bytes".into()))
}

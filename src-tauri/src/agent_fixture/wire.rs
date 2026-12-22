use std::io::{self, BufRead, Write};
use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};

use super::DomainHost;

const FRAME: usize = 1024 * 1024;
const REQUEST: usize = 64 * 1024;
const INVOCATIONS: u32 = 256;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Init {
        version: u8,
        nonce: String,
        case: String,
        seed: Value,
    },
    Invoke {
        version: u8,
        nonce: String,
        id: u32,
        cmd: String,
        args: Value,
    },
    Finish {
        version: u8,
        nonce: String,
        id: u32,
    },
}

fn read(input: &mut impl BufRead, max: usize) -> Result<Request, &'static str> {
    let mut bytes = Vec::new();
    // `take` prevents an absent newline from causing unbounded allocation.
    std::io::Read::take(input, (max + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| "input unavailable")?;
    if bytes.len() > max || bytes.last() != Some(&b'\n') {
        return Err("invalid frame size or termination");
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid request frame")
}

fn send(output: &mut impl Write, nonce: &str, mut reply: Value) -> Result<(), &'static str> {
    reply["version"] = json!(1);
    reply["nonce"] = json!(nonce);
    let bytes = serde_json::to_vec(&reply).map_err(|_| "response unavailable")?;
    if bytes.len() >= FRAME {
        return Err("response too large");
    }
    output
        .write_all(&bytes)
        .and_then(|_| output.write_all(b"\n"))
        .and_then(|_| output.flush())
        .map_err(|_| "output unavailable")
}

fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let Request::Init {
        version: 1,
        nonce,
        case,
        seed,
    } = read(input, FRAME)?
    else {
        return Err("expected init");
    };
    if nonce.len() != 36 || !nonce.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err("invalid nonce");
    }
    let drawer = matches!(
        case.as_str(),
        "navigation.world-picture-close" | "navigation.world-picture-return"
    );
    let writable = match case.as_str() {
        "tags.filter" => false,
        _ if drawer => false,
        "favorites.persist" => true,
        _ => return Err("invalid case"),
    };

    let mut host = DomainHost::open(Path::new(".")).map_err(|_| "case startup failed")?;
    host.writable = writable;
    host.drawer = drawer;
    host.seed(seed).map_err(|_| "seed rejected")?;
    if drawer {
        super::prepare_drawer_tiles()?;
    }
    let favorites = host
        .invoke("worlds_search", json!({"query":{"favoritedOnly":true}}))
        .map_err(|_| "initial favorites unavailable")?;
    let initial: Vec<_> = favorites
        .as_array()
        .ok_or("initial favorites unavailable")?
        .iter()
        .map(|value| &value["id"])
        .collect();
    let commands: Vec<_> = DomainHost::COMMANDS
        .iter()
        .copied()
        .filter(|cmd| {
            (writable || *cmd != "world_set_favorite")
                && (drawer || !super::DRAWER_COMMANDS.contains(cmd))
        })
        .collect();
    send(
        output,
        &nonce,
        json!({"kind":"ready", "commands":commands,
        "substitutions":DomainHost::SUBSTITUTIONS.iter().filter(|label| drawer || !matches!(**label, "no thumbnail worker" | "no SteamVR discovery")).collect::<Vec<_>>(),"initialFavorites":initial}),
    )?;

    let mut processed = 0;
    let mut rejected = 0;
    loop {
        match read(input, REQUEST)? {
            Request::Invoke {
                version: 1,
                nonce: key,
                id,
                cmd,
                args,
            } if key == nonce && id == processed + 1 && id <= INVOCATIONS => {
                processed += 1;
                let reply = match host.invoke(&cmd, args) {
                    Ok(value) => json!({"kind":"result","id":id,"ok":true,"value":value}),
                    Err(_) => {
                        rejected += 1;
                        json!({"kind":"result","id":id,"ok":false})
                    }
                };
                send(output, &nonce, reply)?;
            }
            Request::Finish {
                version: 1,
                nonce: key,
                id,
            } if key == nonce && id == processed => {
                if !input
                    .fill_buf()
                    .map_err(|_| "input unavailable")?
                    .is_empty()
                {
                    return Err("unexpected request after finish");
                }
                host.close().map_err(|_| "case close failed")?;
                return send(
                    output,
                    &nonce,
                    json!({"kind":"done","processed":processed,"rejected":rejected}),
                );
            }
            _ => return Err("unexpected request"),
        }
    }
}

#[test]
#[ignore = "started by the isolated agent runner"]
fn serve() -> Result<(), &'static str> {
    run(&mut io::stdin().lock(), &mut io::stderr().lock())
}

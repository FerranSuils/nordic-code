//! `nordic-remote`: shares folders with the Nordic Code mobile app (port/notes.md "Mobile access").
//!
//!   nordic-remote [--host 127.0.0.1] [--port 47800] [--public-url URL] [--rg PATH] FOLDER...
//!
//! The pairing token is NORDIC_REMOTE_TOKEN when set (at least 32 characters), else a new one each start. The pairing
//! link it prints holds the URL the phone uses: `--public-url`, the owner's tunnel to this port, else the local address.

#![forbid(unsafe_code)]

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use remote::{Root, Server, new_token, pairing_link, pairing_qr};

const USAGE: &str = "usage: nordic-remote [--host 127.0.0.1] [--port 47800] [--public-url URL] [--rg PATH] FOLDER...";

fn main() {
    if let Err(message) = run() {
        eprintln!("nordic-remote: {message}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut host = "127.0.0.1".to_string();
    let mut port = 47800u16;
    let mut public_url = None;
    let mut rg = None;
    let mut folders = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value\n{USAGE}"));
        match arg.as_str() {
            "--host" => host = value("--host")?,
            "--port" => port = value("--port")?.parse().map_err(|_| "--port takes a number".to_string())?,
            "--public-url" => public_url = Some(value("--public-url")?.trim_end_matches('/').to_string()),
            "--rg" => rg = Some(PathBuf::from(value("--rg")?)),
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}\n{USAGE}")),
            _ => folders.push(arg),
        }
    }
    if folders.is_empty() {
        return Err(USAGE.to_string());
    }
    let roots = folders.iter().map(|folder| Root::new(Path::new(folder)).map_err(|err| format!("{folder}: {err}"))).collect::<Result<Vec<_>, _>>()?;
    let token = match std::env::var("NORDIC_REMOTE_TOKEN") {
        Ok(token) if token.len() >= 32 => token,
        Ok(_) => return Err("NORDIC_REMOTE_TOKEN has fewer than 32 characters".to_string()),
        Err(_) => new_token(),
    };
    let rg = rg.or_else(|| find_on_path(if cfg!(windows) { "rg.exe" } else { "rg" }));
    let address = format!("{host}:{port}");
    let url = public_url.unwrap_or_else(|| format!("http://{address}"));
    println!("Nordic Code mobile access");
    for root in &roots {
        println!("  sharing {}", root.path.display());
    }
    println!("  listening on {address}{}", if rg.is_none() { " (no ripgrep on PATH: search is off)" } else { "" });
    println!("  server URL:    {url}");
    println!("  pairing token: {token}");
    let link = pairing_link(&url, &token);
    println!("  pairing link:  {link}");
    println!("Scan with the Nordic Code app (Pair a Computer, Scan QR Code):");
    let qr = pairing_qr(&link);
    if std::io::stdout().is_terminal() {
        // Bright white blocks on black, whatever the terminal's own colors: a phone reads only dark-on-light codes.
        for line in qr.lines() {
            println!("\x1b[97;40m{line}\x1b[0m");
        }
    } else {
        println!("{qr}");
    }
    println!("Anyone with the token can read and change the shared folders: keep it secret.");
    Server::new(roots, token, rg).serve(&address, 4).map_err(|err| format!("{address}: {err}"))
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(binary)).find(|path| path.is_file())
}


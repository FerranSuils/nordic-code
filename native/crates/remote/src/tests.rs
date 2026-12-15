use std::path::PathBuf;

use serde_json::{Value, json};

use super::{Root, Server, pairing_link, pairing_qr};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// A scratch folder `shared` with `a.txt` and `sub/b.txt`, and a `secret.txt` beside it, outside the shared folder.
fn fixture(name: &str) -> (PathBuf, Server) {
    let dir = std::env::temp_dir().join(format!("nordic-remote-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("shared/sub")).unwrap();
    std::fs::write(dir.join("shared/a.txt"), "alpha\n").unwrap();
    std::fs::write(dir.join("shared/sub/b.txt"), "beta needle\n").unwrap();
    std::fs::write(dir.join("secret.txt"), "secret\n").unwrap();
    let server = Server::new(vec![Root::new(&dir.join("shared")).unwrap()], TOKEN.to_string(), None);
    (dir, server)
}

fn call(server: &Server, method: &str, url: &str, body: Value) -> (u16, Value) {
    let response = server.handle(method, url, Some(&format!("Bearer {TOKEN}")), body.to_string().as_bytes());
    (response.status, response.body)
}

#[test]
fn a_request_without_the_token_is_refused() {
    let (dir, server) = fixture("token");
    assert_eq!(server.handle("GET", "/api/info", None, b"").status, 401);
    assert_eq!(server.handle("GET", "/api/info", Some("Bearer wrong"), b"").status, 401);
    assert_eq!(server.handle("GET", "/", None, b"").status, 200, "the service probe needs no token");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn info_names_the_shared_folders() {
    let (dir, server) = fixture("info");
    let (status, body) = call(&server, "GET", "/api/info", json!({}));
    assert_eq!(status, 200);
    assert_eq!(body["roots"], json!([{ "id": 0, "name": "shared" }]));
    assert_eq!(body["search"], false);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_folder_lists_folders_first() {
    let (dir, server) = fixture("list");
    let (status, body) = call(&server, "POST", "/api/list", json!({ "root": 0, "path": "" }));
    assert_eq!(status, 200);
    assert_eq!(body["entries"], json!([{ "name": "sub", "kind": "dir", "size": null }, { "name": "a.txt", "kind": "file", "size": 6 }]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_path_cannot_leave_the_shared_folder() {
    let (dir, server) = fixture("confine");
    for path in ["../secret.txt", "sub/../../secret.txt", "/etc/hosts"] {
        let (status, _) = call(&server, "POST", "/api/read", json!({ "root": 0, "path": path }));
        assert_eq!(status, 403, "{path}");
    }
    let (status, _) = call(&server, "POST", "/api/write", json!({ "root": 0, "path": "../secret.txt", "text": "x" }));
    assert_eq!(status, 403);
    assert_eq!(std::fs::read_to_string(dir.join("secret.txt")).unwrap(), "secret\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_shared_folder_is_refused() {
    let (dir, server) = fixture("link");
    std::os::unix::fs::symlink(dir.join("secret.txt"), dir.join("shared/link.txt")).unwrap();
    let (status, _) = call(&server, "POST", "/api/read", json!({ "root": 0, "path": "link.txt" }));
    assert_eq!(status, 403);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_write_keeps_an_edit_made_on_the_computer() {
    let (dir, server) = fixture("write");
    let (_, read) = call(&server, "POST", "/api/read", json!({ "root": 0, "path": "a.txt" }));
    assert_eq!(read["text"], "alpha\n");
    let version = read["version"].as_u64().unwrap();
    let (status, _) = call(&server, "POST", "/api/write", json!({ "root": 0, "path": "a.txt", "text": "phone\n", "version": version + 1 }));
    assert_eq!(status, 409, "a stale version is refused");
    assert_eq!(std::fs::read_to_string(dir.join("shared/a.txt")).unwrap(), "alpha\n");
    let (status, written) = call(&server, "POST", "/api/write", json!({ "root": 0, "path": "a.txt", "text": "phone\n", "version": version }));
    assert_eq!(status, 200);
    assert!(written["version"].as_u64().is_some());
    assert_eq!(std::fs::read_to_string(dir.join("shared/a.txt")).unwrap(), "phone\n");
    let (status, _) = call(&server, "POST", "/api/write", json!({ "root": 0, "path": "sub/new.txt", "text": "new" }));
    assert_eq!(status, 200, "a new file in a shared folder");
    assert_eq!(std::fs::read_to_string(dir.join("shared/sub/new.txt")).unwrap(), "new");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_binary_file_is_not_sent_as_text() {
    let (dir, server) = fixture("binary");
    std::fs::write(dir.join("shared/image.bin"), [0xff, 0xfe, 0x00]).unwrap();
    let (status, body) = call(&server, "POST", "/api/read", json!({ "root": 0, "path": "image.bin" }));
    assert_eq!(status, 200);
    assert_eq!(body["binary"], true);
    assert!(body.get("text").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn search_without_ripgrep_answers_501() {
    let (dir, server) = fixture("search-off");
    let (status, _) = call(&server, "POST", "/api/search", json!({ "root": 0, "path": "", "query": "needle" }));
    assert_eq!(status, 501);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn search_finds_lines_with_ripgrep() {
    let Some(rg) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|dir| dir.join("rg")).find(|path| path.is_file()) else {
        eprintln!("no rg on PATH: skipped");
        return;
    };
    let (dir, mut server) = fixture("search");
    server.rg = Some(rg);
    let (status, body) = call(&server, "POST", "/api/search", json!({ "root": 0, "path": "", "query": "needle" }));
    assert_eq!(status, 200);
    assert_eq!(body["matches"], json!([{ "path": "sub/b.txt", "line": 1, "text": "beta needle" }]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_pairing_link_carries_the_url_and_token_as_query_values() {
    let link = pairing_link("https://code.example/a b?c", "0123456789abcdef0123456789abcdef");
    assert_eq!(link, "nordiccode://pair?url=https%3A%2F%2Fcode.example%2Fa%20b%3Fc&token=0123456789abcdef0123456789abcdef");
}

#[test]
fn the_pairing_qr_code_is_a_square_of_half_blocks() {
    let qr = pairing_qr(&pairing_link("https://code.example", &"f".repeat(64)));
    let lines: Vec<&str> = qr.lines().collect();
    let width = lines[0].chars().count();
    assert!(lines.iter().all(|line| line.chars().count() == width), "every row has the same width");
    // Two module rows per text row, and a quiet zone of 4 modules on every side.
    assert_eq!(lines.len(), width.div_ceil(2));
    assert!(lines[0].chars().all(|c| c == '█'), "the quiet zone is light");
}

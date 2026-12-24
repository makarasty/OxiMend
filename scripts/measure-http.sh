#!/usr/bin/env bash
# What each way to speak HTTP to the engine adds to a release program. For DECISIONS D21.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

project() { # name, dependency lines; the program comes from stdin
    mkdir -p "$1/src"
    cat > "$1/src/main.rs"
    printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n[dependencies]\n%s\n[profile.release]\nlto = "fat"\ncodegen-units = 1\nstrip = true\npanic = "abort"\n' "$1" "$2" > "$1/Cargo.toml"
}

project nothing '' << 'EOF'
fn main() {
    let port = std::env::args().nth(1).unwrap_or_default();
    println!("{port}");
}
EOF
project own '' << EOF
#[path = "$root/crates/win/src/engine/http.rs"]
mod http;
use std::time::{Duration, Instant};
fn main() {
    let port: u16 = std::env::args().nth(1).unwrap_or_default().parse().unwrap_or(1);
    let until = http::Until { late: Instant::now() + Duration::from_secs(9), stopped: &|| false };
    match http::exchange(([127, 0, 0, 1], port).into(), "key", "/v1", Some("{}"), &until) {
        Ok(answer) => println!("{} {}", answer.status, String::from_utf8_lossy(&answer.body)),
        Err(fault) => println!("{fault:?}"),
    }
}
EOF
project with_minreq 'minreq = "=3.0.0"' << 'EOF'
fn main() {
    let port = std::env::args().nth(1).unwrap_or_default();
    match minreq::post(format!("http://127.0.0.1:{port}/v1"))
        .with_header("Authorization", "Bearer key").with_timeout(9).with_body("{}").send() {
        Ok(answer) => println!("{} {}", answer.status_code, answer.as_str().unwrap_or("?")),
        Err(fault) => println!("{fault:?}"),
    }
}
EOF
project with_ureq 'ureq = { version = "=3.6.0", default-features = false }' << 'EOF'
fn main() {
    let port = std::env::args().nth(1).unwrap_or_default();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(9))).http_status_as_error(false).build().into();
    match agent.post(format!("http://127.0.0.1:{port}/v1")).header("Authorization", "Bearer key").send("{}") {
        Ok(mut answer) => println!("{} {}", answer.status(), answer.body_mut().read_to_string().unwrap_or_default()),
        Err(fault) => println!("{fault:?}"),
    }
}
EOF

cat > server.py << 'EOF'
import http.server
class Answer(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        good = body == b"{}" and self.headers["Authorization"] == "Bearer key"
        self.send_response(200 if good else 400)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"ok")
    def log_message(self, *_): pass
http.server.ThreadingHTTPServer(("127.0.0.1", 18080), Answer).serve_forever()
EOF
python3 server.py & server=$!
trap 'kill $server; rm -rf "$work"' EXIT
sleep 1

echo "$(rustc --version), $(uname -sm)"
echo "| Way | Program, bytes | More than nothing | Crates | Lines | 'unsafe' | Answer |"
base=0
for name in nothing own with_minreq with_ureq; do
    (
        cd "$name"
        cargo build --release --quiet
        cargo vendor --quiet > /dev/null
    )
    size=$(stat -c %s "$name/target/release/$name")
    [ "$name" = nothing ] && base=$size
    crates=$(cd "$name" && cargo tree --prefix none -e normal | sort -u | tail -n +1 | grep -cv "^$name " || true)
    lines=0 unsafe=0
    if [ -d "$name/vendor" ]; then
        used=$(cd "$name" && cargo tree --prefix none -e normal | sort -u | grep -v "^$name " | cut -d' ' -f1)
        for one in $used; do
            [ -d "$name/vendor/$one/src" ] || continue
            lines=$((lines + $(find "$name/vendor/$one/src" -name '*.rs' -exec cat {} + | wc -l)))
            unsafe=$((unsafe + $(find "$name/vendor/$one/src" -name '*.rs' -exec cat {} + | grep -cE '^[^/]*\bunsafe\b' || true)))
        done
    fi
    [ "$name" = own ] && lines=$(wc -l < "$root/crates/win/src/engine/http.rs")
    echo "| $name | $size | $((size - base)) | $crates | $lines | $unsafe | $("$name/target/release/$name" 18080) |"
done

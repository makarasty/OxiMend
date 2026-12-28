//! A program that speaks the HTTP of `llama-server` and misbehaves on demand. Its "model" is a text file with
//! one line for each question, taken from the top. The last line stays. Lines that begin with `start` tell
//! how to start. Beside that file it writes `.runs`, a line of JSON for each start, and `.asked`, a line for
//! each question. What stops it unasked goes to `.trouble`.
//!
//! - `say TEXT`: the model answers TEXT
//! - `slow MS TEXT`: the same after a while
//! - `cut TEXT`: only the first half arrives
//! - `raw TEXT`: TEXT instead of the JSON of the endpoint
//! - `status CODE`: an error
//! - `first`: the first value of the first tool in the schema of the question
//! - `silent`, `die`
//! - `start slow MS`, `start silent`, `start die`
//! - `start robbed`: it does not listen, and ends once there is a file `.robbed`: its port was taken
//!
//! With `--list-devices` it prints the file `devices` of its current folder and ends, with a fault when there
//! is none.
#![allow(
    clippy::unwrap_used,
    reason = "a test program stops at the first surprise"
)]

use std::{
    env, fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

struct Model {
    file: String,
    ready: Instant,
    /// The last question, to tell how much of the next one is known.
    last: String,
}

impl Model {
    /// The next line, or nothing when it does not begin with `start` as `starting` says.
    fn line(&self, starting: bool) -> Option<String> {
        let text = fs::read_to_string(&self.file).unwrap();
        let (line, rest) = text.split_once('\n').unwrap_or((&text, ""));
        if line.starts_with("start ") != starting {
            return None;
        }
        if !rest.trim().is_empty() {
            fs::write(&self.file, rest).unwrap();
        }
        Some(line.trim().to_owned())
    }

    fn note(&self, ending: &str, value: &Value) {
        let mut file = fs::File::options()
            .create(true)
            .append(true)
            .open(format!("{}{ending}", self.file))
            .unwrap();
        writeln!(file, "{value}").unwrap();
    }
}

fn main() {
    let arguments: Vec<String> = env::args().skip(1).collect();
    if arguments == ["--list-devices"] {
        let devices = fs::read_to_string("devices");
        print!("{}", devices.unwrap_or_else(|_| process::exit(1)));
        return;
    }
    let after = |name: &str| {
        let at = arguments.iter().position(|one| one == name).unwrap();
        arguments[at + 1].clone()
    };
    let file = after("--model");
    // Without this a test would see only that the engine is gone, and not why.
    let trouble = format!("{file}.trouble");
    std::panic::set_hook(Box::new(move |panic| {
        let _ = fs::write(&trouble, panic.to_string());
    }));
    let mut model = Model {
        file,
        ready: Instant::now(),
        last: String::new(),
    };
    let names: Vec<String> = env::vars().map(|(name, _)| name).collect();
    let run = json!({ "pid": process::id(), "arguments": arguments, "environment": names,
        "folder": env::current_dir().unwrap() });
    model.note(".runs", &run);
    match model.line(true).as_deref() {
        Some("start die") => process::exit(1),
        Some("start robbed") => {
            while !fs::exists(format!("{}.robbed", model.file)).unwrap() {
                thread::sleep(Duration::from_millis(10));
            }
            process::exit(1)
        }
        Some("start silent") => model.ready += Duration::from_hours(1),
        Some(slow) => model.ready += millis(slow.strip_prefix("start slow ").unwrap()),
        None => {}
    }
    let port: u16 = after("--port").parse().unwrap();
    // A connection of another test may have the port for a moment. `start robbed` plays one that keeps it.
    let host = after("--host");
    let mut listener = TcpListener::bind((&*host, port));
    for _ in 0..100 {
        if listener.is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
        listener = TcpListener::bind((&*host, port));
    }
    let listener = listener.unwrap();
    let model = Arc::new(Mutex::new(model));
    for stream in listener.incoming() {
        let model = Arc::clone(&model);
        thread::spawn(move || answer(stream.unwrap(), &model));
    }
}

fn millis(text: &str) -> Duration {
    Duration::from_millis(text.parse().unwrap())
}

fn answer(mut stream: TcpStream, model: &Mutex<Model>) {
    let mut bytes = Vec::new();
    let mut part = [0; 4096];
    let head = loop {
        if let Some(end) = bytes.windows(4).position(|four| four == b"\r\n\r\n") {
            break end + 4;
        }
        match stream.read(&mut part) {
            Ok(read) if read > 0 => bytes.extend_from_slice(&part[..read]),
            _ => return,
        }
    };
    let text = String::from_utf8(bytes[..head].to_vec()).unwrap();
    if text.starts_with("GET /health ") {
        let ready = model.lock().unwrap().ready <= Instant::now();
        let status = if ready { 200 } else { 503 };
        return send(&mut stream, status, r#"{"status":"ok"}"#, false);
    }
    let key = env::var("LLAMA_API_KEY").unwrap();
    if key.len() != 32 || !text.contains(&format!("Authorization: Bearer {key}\r\n")) {
        return send(&mut stream, 401, "{}", false);
    }
    assert!(text.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
    let (_, length) = text.split_once("Content-Length: ").unwrap();
    let length: usize = length.split_once('\r').unwrap().0.parse().unwrap();
    while bytes.len() < head + length {
        let read = stream.read(&mut part).unwrap();
        bytes.extend_from_slice(&part[..read]);
    }
    let question = String::from_utf8(bytes[head..].to_vec()).unwrap();

    let (line, usage) = {
        let mut model = model.lock().unwrap();
        let same = question.bytes().zip(model.last.bytes());
        let same = same.take_while(|(new, old)| new == old).count();
        model.last.clone_from(&question);
        let body: Value = serde_json::from_str(&question).unwrap();
        model.note(".asked", &body);
        let usage = json!({
            "prompt_tokens": question.len() / 4,
            "prompt_tokens_details": { "cached_tokens": same / 4 },
        });
        (model.line(false).unwrap(), usage)
    };
    let chat = |text: &str| {
        let message = json!({ "role": "assistant", "content": text });
        json!({ "choices": [{ "message": message }], "usage": usage }).to_string()
    };
    let (order, rest) = line.split_once(' ').unwrap_or((&line, ""));
    match order {
        "say" => send(&mut stream, 200, &chat(rest), false),
        "slow" => {
            let (wait, text) = rest.split_once(' ').unwrap();
            thread::sleep(millis(wait));
            send(&mut stream, 200, &chat(text), false);
        }
        "cut" => send(&mut stream, 200, &chat(rest), true),
        "raw" => send(&mut stream, 200, rest, false),
        "status" => send(&mut stream, rest.parse().unwrap(), "{}", false),
        "first" => {
            let body: Value = serde_json::from_str(&question).unwrap();
            let schema = &body["response_format"]["json_schema"]["schema"];
            let step = &schema["anyOf"][0]["properties"];
            let (tool, what) = (&step["tool"]["const"], &step["what"]["enum"][0]);
            let text = json!({ "reason": "the first", "tool": tool, "what": what });
            send(&mut stream, 200, &chat(&text.to_string()), false);
        }
        "silent" => thread::sleep(Duration::from_hours(1)),
        "die" => process::exit(1),
        _ => unreachable!("{line}"),
    }
}

fn send(stream: &mut TcpStream, status: u16, body: &str, cut: bool) {
    let sent = if cut { body.len() / 2 } else { body.len() };
    let head = format!(
        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    // The app may have gone away meanwhile.
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body.as_bytes()[..sent]);
}

//! The download of the model from a server that may do anything. Touches the loopback and a temporary folder.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers of a test"
)]

use std::{
    env, fs,
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    process,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::channel,
    },
    thread,
    time::{Duration, Instant},
};

use mend_core::agent::model::{Model, SMALL};
use mend_win::model::{Fault, Patience, Progress, Store};

const BYTES: usize = 1_000_000;
const HALF: usize = BYTES / 2;
/// Of `file()`, made with another program than the one under test.
const SUM: &str = "260b17c6f59ee941d15d3545108c3ecc32d286f517a978891447e3c4b4dd9792";
/// Nothing in here waits for the end of it.
const LONG: Duration = Duration::from_secs(60);
const PATIENCE: Patience<'_> = Patience {
    silence: LONG,
    pauses: &[Duration::from_millis(10); 2],
};

fn file() -> Vec<u8> {
    (0..BYTES)
        .map(|at| u8::try_from((at * at / 7 + at) % 251).unwrap())
        .collect()
}

fn model(url: &'static str) -> Model {
    Model {
        file: "test.gguf",
        url,
        bytes: BYTES as u64,
        sha256: SUM,
        needs_bytes: 0,
    }
}

/// A folder of one test, gone at its end.
struct Folder(PathBuf);

impl Folder {
    fn new(test: &str) -> Self {
        let folder = env::temp_dir().join(format!("oximend-model-{}-{test}", process::id()));
        fs::create_dir_all(folder.join("OxiMend").join("model")).unwrap();
        Self(folder)
    }

    fn store(&self) -> Store {
        Store::new(&self.0)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join("OxiMend").join("model").join(name)
    }

    fn part(&self) -> PathBuf {
        self.path("test.gguf.part")
    }

    /// What lies in the folder of the model.
    fn names(&self) -> Vec<String> {
        fs::read_dir(self.path(""))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Server {
    url: String,
    /// The head of each request so far.
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `answer` gets the number of the request, its head and the connection, which closes afterwards.
    fn new(answer: impl Fn(usize, &str, &mut TcpStream) + Send + 'static) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}/a/test.gguf", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let list = Arc::clone(&asked);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (mut head, mut byte) = (Vec::new(), [0]);
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(1) => head.push(byte[0]),
                        _ => break,
                    }
                }
                let head = String::from_utf8(head).unwrap();
                let number = {
                    let mut list = list.lock().unwrap();
                    list.push(head.clone());
                    list.len()
                };
                answer(number, &head, &mut stream);
            }
        });
        Self { url, asked }
    }

    /// Says the same to everyone.
    fn says(head: &str, body: Vec<u8>) -> Self {
        let head = head.to_owned();
        Self::new(move |_, _, stream| say(stream, &head, &body))
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn say(stream: &mut TcpStream, head: &str, body: &[u8]) {
    // Whoever has heard enough hangs up, and that is no fault of the server.
    let _ = stream.write_all(format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n").as_bytes());
    let _ = stream.write_all(body);
}

fn whole(stream: &mut TcpStream) {
    let length = format!("200 OK\r\nContent-Length: {BYTES}");
    say(stream, &length, &file());
}

/// Where the request wants to go on.
fn from(head: &str) -> Option<usize> {
    let line = head.lines().find_map(|line| line.strip_prefix("Range: "))?;
    let from = line.strip_prefix("bytes=")?.strip_suffix('-')?;
    Some(from.parse().unwrap())
}

/// What a good server says to a request with a range.
fn rest(head: &str, stream: &mut TcpStream) {
    let from = from(head).unwrap();
    let head = format!(
        "206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{BYTES}",
        BYTES - from,
        BYTES - 1
    );
    say(stream, &head, &file()[from..]);
}

/// Takes everything there is and closes only when the other side does.
fn wait_for_the_end(stream: &mut TcpStream) {
    let _ = stream.read(&mut [0]);
}

fn fetch(folder: &Folder, server: &Server) -> Result<PathBuf, Fault> {
    let model = model("");
    folder
        .store()
        .fetch_from(&server.url, PATIENCE, &model, &|| false, &mut |_| {})
}

fn assert_whole(folder: &Folder, result: Result<PathBuf, Fault>) {
    let path = result.unwrap();
    assert_eq!(path, folder.path("test.gguf"));
    assert!(fs::read(path).unwrap() == file(), "another file arrived");
    assert_eq!(folder.names(), ["test.gguf"]);
}

fn assert_wrong(folder: &Folder, result: &Result<PathBuf, Fault>) {
    assert!(matches!(result, Err(Fault::WrongFile)), "{result:?}");
    assert!(folder.names().is_empty(), "{:?}", folder.names());
}

#[test]
fn a_whole_file_arrives_and_is_not_fetched_twice() {
    let folder = Folder::new("whole");
    let server = Server::new(|_, _, stream| whole(stream));
    let (model, mut heard) = (model(""), Vec::new());
    let started = Instant::now();
    let result =
        folder
            .store()
            .fetch_from(&server.url, PATIENCE, &model, &|| false, &mut |progress| {
                heard.push(progress);
            });
    let most = started.elapsed().as_millis() / 100 + 4;
    assert_whole(&folder, result);
    assert_eq!(heard.first(), Some(&Progress::Here(0)));
    let end = [Progress::Here(BYTES as u64), Progress::Checking];
    assert!(heard.ends_with(&end), "{heard:?}");
    assert!(heard.len() as u128 <= most, "{} of {most}", heard.len());
    assert_eq!(folder.store().here(&model), model.bytes);

    fetch(&folder, &server).unwrap();
    let asked = server.asked();
    assert_eq!(asked.len(), 1);
    let agent = format!("User-Agent: OxiMend/{}\r\n", env!("CARGO_PKG_VERSION"));
    assert!(asked[0].contains(&agent), "{}", asked[0]);
    // Nothing goes along that the server has no need for.
    for line in asked[0].lines().skip(1).filter(|line| !line.is_empty()) {
        let (name, _) = line.split_once(':').unwrap();
        assert!(
            ["Connection", "User-Agent", "Host"].contains(&name),
            "{line}"
        );
    }
}

#[test]
fn a_cut_download_goes_on_where_it_was_cut() {
    let folder = Folder::new("cut");
    let server = Server::new(|number, head, stream| match number {
        1 => {
            let length = format!("200 OK\r\nContent-Length: {BYTES}");
            say(stream, &length, &file()[..HALF]);
        }
        _ => rest(head, stream),
    });
    assert_whole(&folder, fetch(&folder, &server));
    let from: Vec<_> = server.asked().iter().map(|head| from(head)).collect();
    assert_eq!(from, [None, Some(HALF)]);
}

#[test]
fn a_stop_in_a_silent_moment_is_quick_and_keeps_what_is_there() {
    let folder = Folder::new("stop");
    let server = Server::new(|number, head, stream| match number {
        1 => {
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {BYTES}\r\n\r\n");
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&file()[..HALF]).unwrap();
            wait_for_the_end(stream);
        }
        _ => rest(head, stream),
    });
    let (stop, model) = (AtomicBool::new(false), model(""));
    let (result, late) = thread::scope(|scope| {
        let fetching = scope.spawn(|| {
            let stopped = || stop.load(Ordering::Relaxed);
            let store = folder.store();
            let result = store.fetch_from(&server.url, PATIENCE, &model, &stopped, &mut |_| {});
            (result, Instant::now())
        });
        let until = Instant::now() + LONG;
        while folder.store().here(&model) < HALF as u64 && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        // Nothing more comes now.
        thread::sleep(Duration::from_millis(300));
        let asked = Instant::now();
        stop.store(true, Ordering::Relaxed);
        let (result, ended) = fetching.join().unwrap();
        (result, ended - asked)
    });
    assert!(matches!(result, Err(Fault::Stopped)), "{result:?}");
    assert!(late < Duration::from_millis(300), "{late:?}");
    assert_eq!(folder.store().here(&model), HALF as u64);

    assert_whole(&folder, fetch(&folder, &server));
    assert_eq!(from(&server.asked()[1]), Some(HALF));
}

#[test]
fn a_server_without_ranges_starts_the_file_again() {
    let folder = Folder::new("again");
    // Of another file, so it would show if any of it stayed.
    fs::write(folder.part(), vec![7; HALF]).unwrap();
    let server = Server::new(|_, _, stream| whole(stream));
    assert_whole(&folder, fetch(&folder, &server));
    assert_eq!(from(&server.asked()[0]), Some(HALF));
}

#[test]
fn a_file_with_a_wrong_sum_is_deleted() {
    let folder = Folder::new("sum");
    let mut other = file();
    other[HALF] ^= 1;
    let head = format!("200 OK\r\nContent-Length: {BYTES}");
    let server = Server::says(&head, other.clone());
    assert_wrong(&folder, &fetch(&folder, &server));

    // The same from an earlier try: no server is needed to see it.
    fs::write(folder.part(), other).unwrap();
    assert_wrong(&folder, &fetch(&folder, &server));
    assert_eq!(server.asked().len(), 1);

    // And a good one that was only not renamed yet.
    fs::write(folder.part(), file()).unwrap();
    assert_whole(&folder, fetch(&folder, &server));
    assert_eq!(server.asked().len(), 1);
}

#[test]
fn a_file_of_another_length_is_refused() {
    let folder = Folder::new("length");
    let long = [file(), vec![0; 100_000]].concat();
    let told = format!("200 OK\r\nContent-Length: {}", long.len());
    assert_wrong(&folder, &fetch(&folder, &Server::says(&told, long.clone())));
    // Without a length it shows only at the last byte.
    assert_wrong(
        &folder,
        &fetch(&folder, &Server::says("200 OK", long.clone())),
    );
    let short = format!("200 OK\r\nContent-Length: {HALF}");
    let server = Server::says(&short, file()[..HALF].to_vec());
    assert_wrong(&folder, &fetch(&folder, &server));

    fs::write(folder.part(), long).unwrap();
    let server = Server::new(|_, _, stream| whole(stream));
    assert_wrong(&folder, &fetch(&folder, &server));
    assert_eq!(server.asked().len(), 0);

    // The server has less than is here already.
    fs::write(folder.part(), &file()[..HALF]).unwrap();
    let server = Server::says("416 Range Not Satisfiable\r\nContent-Length: 0", Vec::new());
    assert_wrong(&folder, &fetch(&folder, &server));
}

#[test]
fn a_refusal_and_a_wrong_range_leave_the_part_alone() {
    let folder = Folder::new("refused");
    fs::write(folder.part(), &file()[..HALF]).unwrap();
    let last = BYTES - 1;
    let cases = [
        (404, "404 Not Found\r\nContent-Length: 4".to_owned()),
        (206, "206 Partial Content\r\nContent-Length: 4".into()),
        (
            206,
            format!("206 Partial Content\r\nContent-Range: bytes 0-{last}/{BYTES}"),
        ),
        (
            206,
            format!(
                "206 Partial Content\r\nContent-Range: bytes {HALF}-{last}/{}",
                BYTES + 1
            ),
        ),
    ];
    for (status, head) in cases {
        let server = Server::says(&head, b"text".to_vec());
        let result = fetch(&folder, &server);
        assert!(
            matches!(result, Err(Fault::Refused(code)) if code == status),
            "{head}: {result:?}"
        );
        assert_eq!(server.asked().len(), 1, "{head}");
        assert!(fs::read(folder.part()).unwrap() == file()[..HALF], "{head}");
    }
}

#[test]
fn a_redirect_is_followed_with_the_range_and_without_a_cookie() {
    let folder = Folder::new("redirect");
    fs::write(folder.part(), &file()[..HALF]).unwrap();
    let end = Server::new(|_, head, stream| rest(head, stream));
    let head = format!(
        "302 Found\r\nSet-Cookie: who=me; Path=/\r\nLocation: {}?signed=1\r\nContent-Length: 0",
        end.url
    );
    let start = Server::says(&head, Vec::new());
    assert_whole(&folder, fetch(&folder, &start));
    let asked = end.asked();
    assert!(asked[0].starts_with("GET /a/test.gguf?signed=1 "));
    assert!(!asked[0].contains("Cookie"), "{}", asked[0]);

    // One that leads nowhere is told at once.
    let folder = Folder::new("nowhere");
    let server = Server::says("302 Found\r\nContent-Length: 0", Vec::new());
    let result = fetch(&folder, &server);
    // ERROR_WINHTTP_REDIRECT_FAILED
    assert!(matches!(result, Err(Fault::Network(12156))), "{result:?}");
    assert_eq!(server.asked().len(), 1);
}

#[test]
fn silence_is_tried_again_and_then_given_up() {
    let folder = Folder::new("silence");
    let patience = Patience {
        silence: Duration::from_millis(500),
        ..PATIENCE
    };
    let model = model("");
    let fetch = |server: &Server| {
        folder
            .store()
            .fetch_from(&server.url, patience, &model, &|| false, &mut |_| {})
    };
    let mute = Server::new(|_, _, stream| wait_for_the_end(stream));
    let result = fetch(&mute);
    // ERROR_WINHTTP_TIMEOUT
    assert!(matches!(result, Err(Fault::Network(12002))), "{result:?}");
    assert_eq!(mute.asked().len(), 1 + patience.pauses.len());

    let late = Server::new(|number, _, stream| match number {
        1 | 2 => wait_for_the_end(stream),
        _ => whole(stream),
    });
    assert_whole(&folder, fetch(&late));
}

#[test]
fn a_server_that_starts_again_each_time_is_given_up() {
    let folder = Folder::new("circle");
    let server = Server::says(
        &format!("200 OK\r\nContent-Length: {BYTES}"),
        file()[..HALF].to_vec(),
    );
    let result = fetch(&folder, &server);
    assert!(matches!(result, Err(Fault::Network(_))), "{result:?}");
    assert_eq!(server.asked().len(), 1 + PATIENCE.pauses.len());
}

#[test]
fn the_app_fetches_only_over_https() {
    let folder = Folder::new("https");
    let server = Server::new(|_, _, stream| whole(stream));
    let model = model(server.url.clone().leak());
    let result = folder.store().fetch(&model, &|| false, &mut |_| {});
    // ERROR_WINHTTP_UNRECOGNIZED_SCHEME
    assert!(matches!(result, Err(Fault::Network(12006))), "{result:?}");
    assert_eq!(server.asked().len(), 0);
    // The same server and model work past that check, so it is the check that refused.
    assert_whole(&folder, fetch(&folder, &server));
}

#[test]
fn two_at_once_do_not_write_the_same_file() {
    let folder = Folder::new("two");
    let (go, wait) = channel::<()>();
    let server = Server::new(move |_, _, stream| {
        wait.recv().unwrap();
        whole(stream);
    });
    thread::scope(|scope| {
        let first = scope.spawn(|| fetch(&folder, &server));
        let until = Instant::now() + LONG;
        while server.asked().is_empty() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        let second = fetch(&folder, &server);
        go.send(()).unwrap();
        // ERROR_SHARING_VIOLATION
        assert!(
            matches!(&second, Err(Fault::Disk(error)) if error.raw_os_error() == Some(32)),
            "{second:?}"
        );
        assert_whole(&folder, first.join().unwrap());
    });
    assert_eq!(server.asked().len(), 1);
}

#[test]
fn a_folder_that_cannot_be_made_is_a_fault_of_the_disk() {
    let folder = Folder::new("disk");
    fs::remove_dir_all(folder.0.join("OxiMend")).unwrap();
    fs::write(folder.0.join("OxiMend"), "a file").unwrap();
    let server = Server::new(|_, _, stream| whole(stream));
    let result = fetch(&folder, &server);
    assert!(
        matches!(&result, Err(Fault::Disk(error)) if error.kind() != ErrorKind::Other),
        "{result:?}"
    );
    assert_eq!(server.asked().len(), 0);
}

/// Fetches 2.3 GB from the real address into `OXIMEND_MODEL_FOLDER`, with a stop on the way:
/// `cargo test -p mend-win --test model_fetch -- --ignored --nocapture report_real_download`
#[test]
#[ignore = "downloads 2.3 GB"]
fn report_real_download() {
    let folder = PathBuf::from(env::var_os("OXIMEND_MODEL_FOLDER").expect("OXIMEND_MODEL_FOLDER"));
    let store = Store::new(&folder);
    assert_eq!(store.here(&SMALL), 0, "the folder has to be empty");
    let here = Mutex::new(0);
    let started = Instant::now();
    let fetch = |stop_at: u64| {
        store.fetch(
            &SMALL,
            &|| *here.lock().unwrap() >= stop_at,
            &mut |progress| {
                if let Progress::Here(bytes) = progress {
                    *here.lock().unwrap() = bytes;
                }
            },
        )
    };
    let print = |what: &str, bytes: u64, since: Instant| {
        let time = since.elapsed().as_millis().max(1);
        let speed = u128::from(bytes) / time / 1000;
        println!("{what}: {bytes} bytes in {time} ms, {speed} MB/s");
    };
    let first = fetch(200_000_000);
    assert!(matches!(first, Err(Fault::Stopped)), "{first:?}");
    let stopped_at = store.here(&SMALL);
    assert!((200_000_000..SMALL.bytes).contains(&stopped_at));
    print("until the stop", stopped_at, started);

    let resumed = Instant::now();
    let path = fetch(u64::MAX).unwrap();
    print("the rest, checked", SMALL.bytes - stopped_at, resumed);
    print("in all", SMALL.bytes, started);
    assert_eq!(fs::metadata(path).unwrap().len(), SMALL.bytes);
}

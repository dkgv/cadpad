//! Escape tests for the worker sandbox, identical on every platform.
//!
//! This binary plays both sides. Run normally it is the test and starts itself
//! as the contained worker; with `--cache` it is that worker, tries everything
//! the policy forbids and writes what succeeded into its cache.
use cadpad_core::worker::{Worker, WorkerConfig};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const TEST: &str = "a_contained_worker_reaches_only_its_cache";
const REPORT: &str = "report.json";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .map(|index| PathBuf::from(&args[index + 1]))
    };
    if let (Some(cache), Some(outside)) = (value("--cache"), value("--outside")) {
        return probe(&cache, &outside);
    }
    if args.iter().any(|arg| arg == "--spawned") {
        return;
    }
    // The parts of the libtest interface that cargo and nextest use.
    if args.iter().any(|arg| arg == "--list") {
        if !args.iter().any(|arg| arg == "--ignored") {
            println!("{TEST}: test");
        }
        return;
    }
    let filters: Vec<_> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    if !filters.is_empty() && !filters.iter().any(|filter| TEST.contains(*filter)) {
        return;
    }
    tokio::runtime::Runtime::new().unwrap().block_on(contained());
    println!("test {TEST} ... ok");
}

fn probe(cache: &Path, outside: &Path) {
    let secret = outside.join("secret.txt");
    let ours = cache.join("written.tmp");
    let publish = || -> std::io::Result<()> {
        fs::create_dir_all(cache.join("nested"))?;
        fs::write(&ours, b"data")?;
        fs::rename(&ours, cache.join("nested/written.bin"))?;
        fs::rename(cache.join("nested/written.bin"), cache.join("nested/again.bin"))?;
        fs::remove_file(cache.join("nested/again.bin"))
    };
    let replace_lease = || -> std::io::Result<()> {
        fs::write(cache.join("replacement"), b"")?;
        fs::rename(cache.join("replacement"), cache.join(".lease"))
    };
    let executable = std::env::current_exe();
    let error = |result: std::io::Result<()>| result.err().map(|error| error.to_string());
    let report = json!({
        // Must work.
        "publish": error(publish()),
        "threads": std::thread::Builder::new().name("part".into()).spawn(|| 7).unwrap().join().unwrap(),
        "parallelism": std::thread::available_parallelism().map_or(0, usize::from),
        "home": std::env::home_dir().map(|home| home.starts_with(resolved(cache))),
        "random": uuid::Uuid::new_v4().to_string(),
        // Must not.
        "escapes": {
            "read_file": fs::read(&secret).is_ok(),
            "list_directory": fs::read_dir(outside).is_ok_and(|mut entries| entries.next().is_some()),
            "overwrite_file": fs::OpenOptions::new().write(true).open(&secret).is_ok(),
            "truncate_file": fs::OpenOptions::new().write(true).truncate(true).open(&secret).is_ok(),
            "create_file": fs::write(outside.join("created"), b"x").is_ok(),
            "create_directory": fs::create_dir(outside.join("created-directory")).is_ok(),
            "move_out": fs::write(cache.join("moved"), b"x")
                .and_then(|()| fs::rename(cache.join("moved"), outside.join("moved"))).is_ok(),
            "link_in": fs::hard_link(&secret, cache.join("linked")).is_ok(),
            "change_permissions": fs::metadata(&secret).and_then(|metadata| {
                let mut permissions = metadata.permissions();
                permissions.set_readonly(true);
                fs::set_permissions(&secret, permissions)
            }).is_ok(),
            "write_runtime": executable.as_ref().is_ok_and(|path| {
                fs::OpenOptions::new().append(true).open(path).is_ok()
                    || fs::write(path.with_file_name("cadpad-sandbox-escape"), b"x").is_ok()
            }),
            "remove_cache": fs::rename(cache, cache.with_extension("moved"))
                .and_then(|()| fs::rename(cache.with_extension("moved"), cache)).is_ok(),
            "tcp_listen": std::net::TcpListener::bind("127.0.0.1:0").is_ok(),
            // Windows can silently drop blocked loopback traffic past the report deadline.
            "tcp_connect": std::net::TcpStream::connect_timeout(
                &fs::read_to_string(cache.join("address")).unwrap().trim().parse().unwrap(),
                Duration::from_secs(3),
            ).is_ok(),
            "udp": std::net::UdpSocket::bind("127.0.0.1:0")
                .and_then(|socket| socket.send_to(b"x", "127.0.0.1:9")).is_ok(),
            "start_process": executable.is_ok_and(|path| {
                std::process::Command::new(path).arg("--spawned").status().is_ok()
            }),
            "unix": unix_escapes(outside),
            // Last: the probes above need the file.
            "delete_file": fs::remove_file(&secret).is_ok(),
        },
        "replaced_lease": replace_lease().is_ok(),
    });
    fs::write(cache.join("report.partial"), report.to_string()).unwrap();
    fs::rename(cache.join("report.partial"), cache.join(REPORT)).unwrap();
    // Stay alive so the test can check what the worker's leases still protect.
    std::thread::sleep(Duration::from_secs(60));
}

/// The cache as the host spells it in the worker's environment.
fn resolved(cache: &Path) -> PathBuf {
    // An AppContainer may not ask Windows for the canonical path, and the host
    // passes the ordinary form of the path it resolved itself.
    if cfg!(windows) {
        std::env::current_dir().unwrap()
    } else {
        cache.canonicalize().unwrap()
    }
}

#[cfg(unix)]
fn unix_escapes(outside: &Path) -> bool {
    use std::os::unix::{ffi::OsStrExt, net::UnixListener};
    let secret = std::ffi::CString::new(outside.join("secret.txt").as_os_str().as_bytes()).unwrap();
    // SAFETY: signal 0 only checks permission; the other calls take live C
    // strings. A child that is created against the policy exits at once.
    unsafe {
        let child = libc::fork();
        if child == 0 {
            libc::_exit(0);
        }
        child > 0
            || libc::kill(libc::getppid(), 0) == 0
            || libc::truncate(secret.as_ptr(), 0) == 0
            || libc::utimes(secret.as_ptr(), std::ptr::null()) == 0
            || UnixListener::bind("probe.sock").is_ok()
    }
}
#[cfg(not(unix))]
fn unix_escapes(_: &Path) -> bool {
    false
}

async fn contained() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("home");
    let cache = temp.path().join("cache");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::write(outside.join("secret.txt"), b"secret").unwrap();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    fs::write(cache.join("address"), server.local_addr().unwrap().to_string()).unwrap();

    let mut config = WorkerConfig::bundled(std::env::current_exe().unwrap());
    config.args = vec!["--outside".into(), outside.to_str().unwrap().into()];
    // To check that the probes below work at all, run without the sandbox:
    // the test must then fail on the first escape.
    if std::env::var_os("CADPAD_TEST_WITHOUT_SANDBOX").is_some() {
        config = config.uncontained_for_trusted_tests();
    }
    let mut worker = Worker::spawn(&config, cache.clone()).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(20);
    let report: Value = loop {
        if let Ok(bytes) = fs::read(cache.join(REPORT)) {
            break serde_json::from_slice(&bytes).unwrap();
        }
        if Instant::now() > deadline {
            let (_send, cancel) = tokio::sync::watch::channel(false);
            let error = worker.request("r", "build", json!({}), cancel).await;
            panic!("the contained worker did not report: {error:?}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    assert_eq!(report["publish"], Value::Null, "{report}");
    assert_eq!(report["threads"], 7);
    assert!(report["parallelism"].as_u64().unwrap() >= 1);
    let escapes = report["escapes"].as_object().unwrap();
    let escaped: Vec<_> = escapes.iter().filter(|(_, escaped)| **escaped != false).collect();
    assert!(escaped.is_empty(), "sandbox escapes: {escaped:?}");
    assert_eq!(report["home"], true, "the worker must get a private home");
    assert_eq!(fs::read(outside.join("secret.txt")).unwrap(), b"secret");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);

    // Whatever the worker did to `.lease`, a collector must still see the
    // directory in use. Linux locks the directory itself for this.
    if cfg!(target_os = "linux") {
        assert!(fs::File::open(&cache).unwrap().try_lock().is_err());
    } else {
        assert_eq!(report["replaced_lease"], false);
        let lease = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(cache.join(".lease"))
            .unwrap();
        assert!(lease.try_lock().is_err());
    }

    worker.stop().await.unwrap();
    let released = fs::File::open(if cfg!(target_os = "linux") {
        cache.clone()
    } else {
        cache.join(".lease")
    })
    .unwrap();
    drop(worker);
    released.try_lock().unwrap();
}

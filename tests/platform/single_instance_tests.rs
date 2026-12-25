use super::*;

pub(crate) fn acquire_isolated_for_test(tag: &str) -> SingleInstanceGuard {
    let port_file =
        std::env::temp_dir().join(format!("svp_app_test_{}_{tag}.port", std::process::id()));
    let _ = fs::remove_file(&port_file);
    match acquire_with_port_file(&port_file, None) {
        AcquireResult::Primary(g) => g,
        AcquireResult::ForwardedToExisting => panic!("isolated test port file must be primary"),
    }
}

fn temp_port_file(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("svp_test_{}_{name}.port", std::process::id()))
}

#[test]
fn test_single_instance_forwards_focus_and_file() {
    let port_file = temp_port_file("forward");
    let _ = fs::remove_file(&port_file);

    let guard = match acquire_with_port_file(&port_file, None) {
        AcquireResult::Primary(g) => g,
        AcquireResult::ForwardedToExisting => panic!("expected primary instance"),
    };

    // Second launch with no file should forward a focus-only message.
    assert!(matches!(
        acquire_with_port_file(&port_file, None),
        AcquireResult::ForwardedToExisting
    ));

    // Third launch with a file should forward the resolved file path.
    let sample_path = PathBuf::from("sample_video.mp4");
    assert!(matches!(
        acquire_with_port_file(&port_file, Some(&sample_path)),
        AcquireResult::ForwardedToExisting
    ));

    let msgs = guard.drain_messages();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].path, None);
    assert_eq!(msgs[1].path, Some(resolve_absolute_path(&sample_path)));

    drop(guard);
    assert!(!port_file.exists(), "port file should be removed on drop");
}

#[test]
fn test_stale_port_file_recovers_as_primary() {
    let port_file = temp_port_file("stale");
    fs::write(&port_file, "1").expect("write stale port file");

    let guard = match acquire_with_port_file(&port_file, None) {
        AcquireResult::Primary(g) => g,
        AcquireResult::ForwardedToExisting => panic!("expected stale port file recovery"),
    };
    assert!(guard.port > 0);
    drop(guard);
}

#[test]
fn test_unrelated_listener_is_ignored() {
    let fake = TcpListener::bind("127.0.0.1:0").unwrap();
    let fake_port = fake.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = fake.accept() {
            let _ = writeln!(stream, "NOT_SVP 1234");
        }
    });

    let port_file = temp_port_file("unrelated");
    fs::write(&port_file, fake_port.to_string()).unwrap();

    let guard = match acquire_with_port_file(&port_file, None) {
        AcquireResult::Primary(g) => g,
        AcquireResult::ForwardedToExisting => panic!("should not forward to unrelated server"),
    };
    let _ = handle.join();
    drop(guard);
}

#[test]
fn test_unicode_relative_paths_and_malformed_ipc_clients_resilience() {
    let port_file = temp_port_file("resilience");
    let _ = fs::remove_file(&port_file);

    let guard = match acquire_with_port_file(&port_file, None) {
        AcquireResult::Primary(g) => g,
        AcquireResult::ForwardedToExisting => panic!("expected primary"),
    };
    guard.set_context(egui::Context::default());
    let addr = SocketAddr::from(([127, 0, 0, 1], guard.port));

    // 1. Malformed JSON client must be ignored without crashing the IPC listener thread.
    {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(100)).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut banner = String::new();
        r.read_line(&mut banner).unwrap();
        assert!(banner.starts_with(HELLO_PREFIX));
        writeln!(s, "{{corrupt_json").unwrap();
    }

    // 2. Wrong `app` tag client must also be rejected without queuing any message.
    {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(100)).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut banner = String::new();
        r.read_line(&mut banner).unwrap();
        writeln!(s, r#"{{"app":"some-other-player","path":"intruder.mp4"}}"#).unwrap();
    }

    thread::sleep(Duration::from_millis(25));
    assert!(
        guard.drain_messages().is_empty(),
        "malformed or foreign-tag IPC messages must never enter the queue"
    );

    // 3. Subsequent legitimate launch with Korean/spaces relative path must still succeed.
    let unicode_rel = PathBuf::from("폴더 테스트/세로 영상 (4K 60fps).mp4");
    assert!(unicode_rel.is_relative());
    let resolved = resolve_absolute_path(&unicode_rel);
    assert!(resolved.is_absolute());

    assert!(matches!(
        acquire_with_port_file(&port_file, Some(&unicode_rel)),
        AcquireResult::ForwardedToExisting
    ));

    let drained = guard.drain_messages();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].path, Some(resolved));
    // Draining again immediately must be a lock-free empty fast path.
    assert!(guard.drain_messages().is_empty());

    drop(guard);
}

#[test]
fn test_drop_preserves_port_file_if_overwritten_by_newer_instance() {
    let port_file = temp_port_file("ownership");
    let _ = fs::remove_file(&port_file);

    let guard = match acquire_with_port_file(&port_file, None) {
        AcquireResult::Primary(g) => g,
        AcquireResult::ForwardedToExisting => panic!("expected primary"),
    };

    // Simulate a newer primary overwriting the port file with a different port.
    let other_port = if guard.port == 54321 { 54322 } else { 54321 };
    fs::write(&port_file, other_port.to_string()).unwrap();

    drop(guard);
    assert_eq!(
        read_port_file(&port_file),
        Some(other_port),
        "dropping an old guard must not delete a port file owned by another port"
    );
    let _ = fs::remove_file(&port_file);
}

use super::*;

fn build_rrq(filename: &str, opts: &[(&str, &str)]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&OP_RRQ.to_be_bytes());
    p.extend_from_slice(filename.as_bytes());
    p.push(0);
    p.extend_from_slice(b"octet\0");
    for (k, v) in opts {
        p.extend_from_slice(k.as_bytes());
        p.push(0);
        p.extend_from_slice(v.as_bytes());
        p.push(0);
    }
    p
}

fn parse_oack(pkt: &[u8]) -> Vec<(String, String)> {
    assert_eq!(u16::from_be_bytes([pkt[0], pkt[1]]), OP_OACK);
    let mut fields = pkt[2..].split(|&b| b == 0);
    let mut out = Vec::new();
    while let (Some(k), Some(v)) = (fields.next(), fields.next()) {
        if k.is_empty() {
            break;
        }
        out.push((
            String::from_utf8_lossy(k).into_owned(),
            String::from_utf8_lossy(v).into_owned(),
        ));
    }
    out
}

fn send_ack(sock: &UdpSocket, peer: SocketAddr, block: u16) {
    let mut pkt = [0u8; 4];
    pkt[0..2].copy_from_slice(&OP_ACK.to_be_bytes());
    pkt[2..4].copy_from_slice(&block.to_be_bytes());
    sock.send_to(&pkt, peer).unwrap();
}

fn spawn_server(root: &Path) -> (SocketAddr, Arc<AtomicBool>, thread::JoinHandle<()>) {
    // Bound before anybody sends: a request that finds no port comes back as an error on Windows.
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let root_c = root.to_path_buf();
    let handle = thread::spawn(move || {
        serve_socket(&root_c, sock, stop_c).unwrap();
    });
    (addr, stop, handle)
}

#[test]
fn resolve_path_folds_case_and_rejects_traversal() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("boot");
    fs::create_dir_all(&dir).unwrap();
    let bcd = dir.join("bcd");
    fs::write(&bcd, b"ok").unwrap();
    assert_eq!(resolve_path(tmp.path(), r"\Boot\BCD").unwrap(), bcd);
    assert!(resolve_path(tmp.path(), "../secret").is_err());
    assert!(resolve_path(tmp.path(), "boot/../boot/bcd").is_err());
    assert!(resolve_path(tmp.path(), "boot/bcd\0").is_err());
    assert!(resolve_path(tmp.path(), "missing").is_err());
}

#[test]
fn parse_rrq_clamps_options_and_rejects_wrq() {
    let pkt = build_rrq(
        r"\sources\boot.wim",
        &[("blksize", "65535"), ("tsize", "0"), ("windowsize", "999")],
    );
    let r = parse_rrq(&pkt).unwrap();
    assert_eq!(r.filename, r"\sources\boot.wim");
    assert_eq!(r.blksize, Some(MAX_BLKSIZE));
    assert!(r.tsize);
    assert_eq!(r.windowsize, Some(MAX_WINDOWSIZE));

    let small = build_rrq("a", &[("blksize", "256")]);
    assert_eq!(parse_rrq(&small).unwrap().blksize, Some(256));
    let tiny = build_rrq("a", &[("blksize", "4")]);
    assert_eq!(parse_rrq(&tiny).unwrap().blksize, None);

    let wrq = [0, 2, b'a', 0, b'o', b'c', b't', b'e', b't', 0];
    assert_eq!(parse_rrq(&wrq).unwrap_err().code, ERR_ACCESS_VIOLATION);
}

#[test]
fn loopback_plain_windowed_probe_and_partial_ack() {
    let tmp = tempfile::tempdir().unwrap();
    let exact: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
    let big: Vec<u8> = (0..22_000).map(|i| (i % 253) as u8).collect();
    fs::write(tmp.path().join("exact.bin"), &exact).unwrap();
    fs::write(tmp.path().join("big.bin"), &big).unwrap();

    let (addr, stop, handle) = spawn_server(tmp.path());
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut buf = [0u8; 4096];

    // 1. Plain 512 B transfer of an exact multiple (2 full + 1 empty block).
    client.send_to(&build_rrq("exact.bin", &[]), addr).unwrap();
    let mut got = Vec::new();
    let mut tid = None;
    for expected in 1u16..=3 {
        let (n, peer) = client.recv_from(&mut buf).unwrap();
        tid.get_or_insert(peer);
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), OP_DATA);
        assert_eq!(u16::from_be_bytes([buf[2], buf[3]]), expected);
        got.extend_from_slice(&buf[4..n]);
        send_ack(&client, peer, expected);
    }
    assert_eq!(got, exact);

    // 2. tsize probe aborted with ERROR 0 (bootmgfw.efi pattern).
    client.send_to(&build_rrq("big.bin", &[("tsize", "0")]), addr).unwrap();
    let (n, peer) = client.recv_from(&mut buf).unwrap();
    assert_eq!(parse_oack(&buf[..n]), vec![("tsize".into(), "22000".into())]);
    client.send_to(&encode_error(0, "aborted"), peer).unwrap();

    // 3. RFC 7440 windowed transfer (blksize=1024, windowsize=8) with intentional partial ACK at block 3.
    client
        .send_to(&build_rrq("big.bin", &[("blksize", "1024"), ("windowsize", "8")]), addr)
        .unwrap();
    let (n, peer) = client.recv_from(&mut buf).unwrap();
    assert_eq!(
        parse_oack(&buf[..n]),
        vec![("blksize".into(), "1024".into()), ("windowsize".into(), "8".into())]
    );
    send_ack(&client, peer, 0);

    let mut received = Vec::new();
    let mut expected = 1u16;
    let mut forced_partial = false;
    loop {
        let mut win = 0u16;
        let mut last = expected - 1;
        let mut done = false;
        while win < 8 {
            let (n, _) = client.recv_from(&mut buf).unwrap();
            assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), OP_DATA);
            let blk = u16::from_be_bytes([buf[2], buf[3]]);
            assert_eq!(blk, expected);
            received.extend_from_slice(&buf[4..n]);
            last = blk;
            expected += 1;
            win += 1;
            if n < 1028 {
                done = true;
                break;
            }
            if !forced_partial && blk == 3 {
                // Drain the rest of the first window and only ACK block 3.
                for _ in 0..5 {
                    let _ = client.recv_from(&mut buf).unwrap();
                }
                forced_partial = true;
                break;
            }
        }
        send_ack(&client, peer, last);
        if done {
            break;
        }
    }
    assert!(forced_partial);
    assert_eq!(received, big);

    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn loopback_wds_window_changes_follow_acknowledged_blocks() {
    let invalid = parse_rrq(&build_rrq("a", &[("msftwindow", "27182")])).unwrap();
    assert!(encode_oack(&invalid, 0).is_none());
    assert_eq!(ack_window(&[0, 4, 0, 1, 8], false, 4), 4);
    assert_eq!(ack_window(&[0, 4, 0, 1, 0], true, 4), 4);

    let tmp = tempfile::tempdir().unwrap();
    let contents: Vec<u8> = (0..1600).map(|i| (i % 251) as u8).collect();
    fs::write(tmp.path().join("a.bin"), &contents).unwrap();
    let (addr, stop, handle) = spawn_server(tmp.path());
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut buf = [0; 1024];
    client
        .send_to(
            &build_rrq("a.bin", &[("blksize", "256"), ("MsFtWiNdOw", "31416")]),
            addr,
        )
        .unwrap();
    let (length, peer) = client.recv_from(&mut buf).unwrap();
    assert_eq!(
        parse_oack(&buf[..length]),
        vec![("blksize".into(), "256".into()), ("msftwindow".into(), "27182".into())]
    );

    let mut ack = [0, OP_ACK as u8, 0, 0, 2];
    client.send_to(&ack, peer).unwrap();
    let mut received = Vec::new();
    for (blocks, acknowledged, next_window) in [(1..=2, 1, 3), (2..=4, 4, 1), (5..=5, 5, 2), (6..=7, 7, 0)] {
        for block in blocks {
            let (length, sender) = client.recv_from(&mut buf).unwrap();
            assert_eq!(sender, peer);
            assert_eq!(&buf[..4], &[0, OP_DATA as u8, 0, block]);
            if block <= acknowledged {
                received.extend_from_slice(&buf[4..length]);
            }
        }
        ack[3] = acknowledged;
        ack[4] = next_window;
        client.send_to(&ack, peer).unwrap();
    }
    assert_eq!(received, contents);
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn one_pc_cannot_take_the_places_of_all() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.bin"), b"short").unwrap();
    let (addr, stop, handle) = spawn_server(tmp.path());
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = [0u8; 2048];
    // Larger than any request: on Windows the receive reports an error, and the server goes on.
    client.send_to(&[0; 4000], addr).unwrap();
    thread::sleep(Duration::from_millis(100));
    while client.set_nonblocking(true).is_ok() && client.recv_from(&mut buf).is_ok() {}
    client.set_nonblocking(false).unwrap();

    let ask = build_rrq("a.bin", &[("timeout", "255")]);
    assert_eq!(
        wait_for(&parse_rrq(&ask).unwrap()),
        Duration::from_secs(MAX_TIMEOUT_SECS)
    );
    let mut answers = Vec::new();
    for _ in 0..=MAX_PER_PC {
        client.send_to(&ask, addr).unwrap();
        let (_, peer) = client.recv_from(&mut buf).unwrap();
        answers.push((u16::from_be_bytes([buf[0], buf[1]]), peer));
    }
    let (busy, open) = answers.split_last().unwrap();
    assert!(
        busy.0 == OP_ERROR && open.iter().all(|(op, _)| *op == OP_OACK),
        "{answers:?}"
    );
    // A PC that gives up gets its place back.
    for (_, peer) in open {
        client.send_to(&encode_error(0, "enough"), *peer).unwrap();
    }
    thread::sleep(Duration::from_millis(300));
    client.send_to(&ask, addr).unwrap();
    client.recv_from(&mut buf).unwrap();
    assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), OP_OACK);
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    // Many PCs fit, but not any number.
    let places = Places::default();
    let pc = |i: usize| IpAddr::from([10, 20, (i / 250) as u8, (i % 250) as u8]);
    let taken: Vec<_> = (0..MAX_CONCURRENT)
        .map(|i| Place::take(&places, pc(i)).unwrap())
        .collect();
    assert!(Place::take(&places, pc(MAX_CONCURRENT)).is_none());
    drop(taken);
    assert!(places.lock().unwrap().is_empty());
}

#[test]
fn a_rule_lowers_what_a_pc_asks_for() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.bin"), b"short").unwrap();
    fs::write(tmp.path().join("tftp.conf"), "127.0.0.1=1024,2").unwrap();
    fs::write(tmp.path().join(".transfers.jsonl"), b"{}").unwrap();
    let (addr, stop, handle) = spawn_server(tmp.path());
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = [0u8; 2048];
    for (asked, answered) in [(("4096", "16"), ("1024", "2")), (("512", "1"), ("512", "1"))] {
        let options = [("blksize", asked.0), ("windowsize", asked.1)];
        client.send_to(&build_rrq("a.bin", &options), addr).unwrap();
        let (n, peer) = client.recv_from(&mut buf).unwrap();
        let oack = parse_oack(&buf[..n]);
        assert_eq!((oack[0].1.as_str(), oack[1].1.as_str()), answered);
        client.send_to(&encode_error(0, "enough"), peer).unwrap();
    }
    client.send_to(&build_rrq(".transfers.jsonl", &[]), addr).unwrap();
    client.recv_from(&mut buf).unwrap();
    assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), OP_ERROR);
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn a_lost_first_block_is_resent_without_waiting_for_the_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..40_000).map(|i| (i % 249) as u8).collect();
    fs::write(tmp.path().join("boot.bin"), &data).unwrap();
    let (addr, stop, handle) = spawn_server(tmp.path());
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let options = [("blksize", "1024"), ("windowsize", "4"), ("timeout", "5")];
    client.send_to(&build_rrq("boot.bin", &options), addr).unwrap();
    let mut buf = [0u8; 2048];
    let (_, peer) = client.recv_from(&mut buf).unwrap();
    send_ack(&client, peer, 0);

    // Drop block 1 of three windows and acknowledge the block before it.
    let started = Instant::now();
    let mut drop_blocks = vec![17u16, 9, 1];
    let mut received = Vec::new();
    let mut expected = 1u16;
    loop {
        let (n, _) = client.recv_from(&mut buf).unwrap();
        let block = u16::from_be_bytes([buf[2], buf[3]]);
        if drop_blocks.last() == Some(&block) {
            drop_blocks.pop();
            for _ in 0..3 {
                client.recv_from(&mut buf).unwrap();
            }
            send_ack(&client, peer, expected - 1);
            continue;
        }
        assert_eq!(block, expected);
        received.extend_from_slice(&buf[4..n]);
        expected += 1;
        if n < 1028 || block % 4 == 0 {
            send_ack(&client, peer, block);
        }
        if n < 1028 {
            break;
        }
    }
    assert!(drop_blocks.is_empty());
    assert_eq!(received, data);
    assert!(started.elapsed() < Duration::from_secs(4), "waited for the timeout");
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn pacing_starts_after_a_loss_and_ends_when_the_transfer_is_clean() {
    let mut pacer = Pacer::default();
    let timeout = Duration::from_secs(3);
    assert_eq!(pacer.gap, Duration::ZERO);
    assert_eq!(pacer.retransmit_after(timeout, 0), timeout);
    for _ in 0..20 {
        pacer.lost();
    }
    assert_eq!(pacer.gap, MAX_BLOCK_GAP);
    for _ in 0..CLEAN_WINDOWS * 20 {
        pacer.acked(Duration::from_millis(1));
    }
    assert_eq!(pacer.gap, Duration::ZERO);
    assert_eq!(pacer.retransmit_after(timeout, 0), MIN_RETRANSMIT);
    assert_eq!(pacer.retransmit_after(timeout, 9), timeout);
}

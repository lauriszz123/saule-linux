//! `sound_gate.rs`: PulseAudio's packets, whole and in pieces.

use super::*;

fn packet(stream: u32, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for number in [bytes.len() as u32, stream, 0, 0, 0] {
        out.extend_from_slice(&number.to_be_bytes());
    }
    out.extend_from_slice(bytes);
    out
}

fn command(number: u32, tag: u32, rest: &[u8]) -> Vec<u8> {
    let mut out = vec![b'L'];
    out.extend_from_slice(&number.to_be_bytes());
    out.push(b'L');
    out.extend_from_slice(&tag.to_be_bytes());
    out.extend_from_slice(rest);
    packet(ALL_ONES, &out)
}

#[test]
fn what_an_app_says_goes_on_whole_but_for_a_recording_refused() {
    let plays = command(3, 7, b"a stream to play");
    let records = command(CREATE_RECORD_STREAM, 8, b"one to record");
    let sound = packet(2, &[9; 5000]);
    let after = command(20, 9, b"");
    let all = [&plays[..], &records, &sound, &after].concat();
    for piece in [1, 3, 19, 20, 21, 4096, all.len()] {
        for (may, want) in [(true, all.clone()), (false, [&plays[..], &sound, &after].concat())] {
            let (mut way, mut out, mut asked) = (ToServer::new(), Vec::new(), Vec::new());
            for bytes in all.chunks(piece) {
                way.take(bytes, &mut out, |tag| {
                    asked.push(tag);
                    may
                })
                .unwrap();
            }
            assert_eq!(asked, [8], "{piece} at a time");
            assert!(out == want, "{piece} at a time, {may}");
        }
    }
}

#[test]
fn a_recording_is_silent_until_it_is_allowed_and_no_word_is_changed() {
    let (word, heard) = (command(2, 1, b"a reply"), packet(4, &[5; 3000]));
    let silence = packet(4, &[0; 3000]);
    let all = [&word[..], &heard, &word, &heard].concat();
    for piece in [1, 7, 20, 1000, all.len()] {
        for (silent, sound) in [(true, &silence), (false, &heard)] {
            let (mut way, mut out) = (ToApp::new(), Vec::new());
            for bytes in all.chunks(piece) {
                way.take(bytes, &mut out, silent);
            }
            assert!(out == [&word[..], sound, &word, sound].concat(), "{piece} at a time, {silent}");
            assert!(way.between());
        }
    }
}

#[test]
fn a_command_without_end_is_hung_up_on() {
    let mut long = packet(ALL_ONES, b"");
    long[..4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(ToServer::new().take(&long, &mut Vec::new(), |_| true).is_err());
}

#[test]
fn an_app_s_recording_is_carried_silent_then_heard_then_refused() {
    let (mut app, ours) = UnixStream::pair().unwrap();
    let (theirs, mut server) = UnixStream::pair().unwrap();
    for end in [&app, &server] {
        end.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let leave = Leave::new(false);
    let carried = {
        let leave = leave.clone();
        std::thread::spawn(move || carry(ours, theirs, &leave, |_| {}))
    };
    let whole = |from: &mut UnixStream, like: &[u8]| {
        let mut got = vec![0; like.len()];
        from.read_exact(&mut got).unwrap();
        got
    };
    // Not answered yet: it begins all the same.
    let records = command(CREATE_RECORD_STREAM, 3, b"");
    app.write_all(&records).unwrap();
    assert_eq!(whole(&mut server, &records), records);
    let sound = packet(0, &[7; 100]);
    server.write_all(&sound).unwrap();
    assert_eq!(whole(&mut app, &sound), packet(0, &[0; 100]));
    leave.is(true, false);
    server.write_all(&sound).unwrap();
    assert_eq!(whole(&mut app, &sound), sound);
    // Turned off: silent again, and the next is told.
    leave.is(false, true);
    server.write_all(&sound).unwrap();
    assert_eq!(whole(&mut app, &sound), packet(0, &[0; 100]));
    app.write_all(&command(CREATE_RECORD_STREAM, 4, b"")).unwrap();
    assert_eq!(whole(&mut app, &denied(4)), denied(4));
    // It ends with the app.
    drop(app);
    let _ = carried.join().unwrap();
    assert_eq!(server.read(&mut [0; 8]).unwrap(), 0);
}

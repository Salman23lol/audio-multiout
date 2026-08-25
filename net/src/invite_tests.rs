//! An invite is the one thing a host sends and a guest pastes, so it is read
//! by people rather than by machines: out loud, out of a wrapped mail, out of
//! a message with quotation marks around it. These tests are mostly about
//! being understood anyway — and about refusing the rest with a sentence
//! somebody can act on.

use super::*;

fn key() -> RoomKey {
    RoomKey::generate().expect("the machine should have randomness")
}

/// Refuse `text`, and insist the refusal is worth reading.
fn refusal(text: &str) -> String {
    match parse(text) {
        Ok(invite) => panic!(
            "{text:?} should not have been accepted as {:?}",
            invite.target
        ),
        Err(e) => {
            assert!(
                e.len() > 15,
                "{text:?} was refused with only {e:?}, which tells nobody what to do"
            );
            assert!(
                !e.to_lowercase().contains("invalid"),
                "\"invalid\" is not a reason: {e}"
            );
            e
        }
    }
}

fn server_of(invite: &Invite) -> &str {
    match &invite.target {
        Target::Server(s) => s,
        other => panic!("expected a server, got {other:?}"),
    }
}

/* ----------------------------------------------------------- round trips -- */

#[test]
fn an_invite_survives_being_sent_and_pasted_back() {
    let original = key();
    let text = to_text(&original, Some("rooms.example.org"));

    let invite = parse(&text).expect("our own invite should parse");
    assert_eq!(invite.key, original);
    assert_eq!(
        invite.target,
        Target::Server(format!("rooms.example.org:{DEFAULT_PORT}"))
    );
}

#[test]
fn a_key_on_its_own_is_an_invite_that_names_no_server() {
    // A room that never leaves the building has no server to name, so the
    // caller pairs the key with a room the user picked from discovery.
    let original = key();
    let text = to_text(&original, None);

    assert_eq!(text, original.to_text());
    let invite = parse(&text).expect("a bare key is an invite");
    assert_eq!(invite.key, original);
    assert_eq!(invite.target, Target::Unspecified);
}

#[test]
fn the_key_and_the_server_are_joined_by_a_single_at_sign() {
    let k = key();
    let text = to_text(&k, Some("rooms.example.org"));
    assert_eq!(text, format!("{}@rooms.example.org", k.to_text()));
    assert_eq!(text.matches('@').count(), 1);
}

/* ----------------------------------------------------------------- ports -- */

#[test]
fn the_usual_port_is_never_written_down() {
    // The difference between something a person can read down the telephone
    // and something they cannot is largely how much of it is numbers.
    let k = key();
    let text = to_text(&k, Some(&format!("rooms.example.org:{DEFAULT_PORT}")));

    assert_eq!(text, format!("{}@rooms.example.org", k.to_text()));
    assert!(!text.contains(&DEFAULT_PORT.to_string()), "{text}");

    // And it comes back, because a caller that has to connect needs a port.
    let invite = parse(&text).unwrap();
    assert_eq!(
        server_of(&invite),
        format!("rooms.example.org:{DEFAULT_PORT}")
    );
}

#[test]
fn a_server_on_an_unusual_port_keeps_it() {
    let k = key();
    let text = to_text(&k, Some("rooms.example.org:9001"));

    assert!(text.ends_with("@rooms.example.org:9001"), "{text}");
    let invite = parse(&text).unwrap();
    assert_eq!(invite.key, k);
    assert_eq!(server_of(&invite), "rooms.example.org:9001");
}

/* ------------------------------------------------------------ forgiveness -- */

#[test]
fn an_invite_is_read_back_however_it_was_pasted() {
    let k = key();
    let text = to_text(&k, Some("rooms.example.org"));

    for pasted in [
        format!("  {text}  "),
        format!("\n{text}\n"),
        format!("\"{text}\""),
        format!("<{text}>"),
        format!("\u{201c}{text}\u{201d}"),
        format!("\r\n  \"<{text}>\"  \r\n"),
        text.to_lowercase(),
        text.replace('@', " @ "),
    ] {
        let invite = parse(&pasted).unwrap_or_else(|e| panic!("{pasted:?} was refused: {e}"));
        assert_eq!(invite.key, k, "wrong key from {pasted:?}");
        assert_eq!(
            server_of(&invite),
            format!("rooms.example.org:{DEFAULT_PORT}"),
            "wrong server from {pasted:?}"
        );
    }
}

#[test]
fn a_line_wrapped_in_the_middle_of_the_key_still_parses() {
    // Mail clients wrap at column seventy-two, which lands inside a key that
    // is fifty-two characters plus its grouping.
    let k = key();
    let text = to_text(&k, Some("rooms.example.org"));
    let wrapped = format!("{}\r\n{}", &text[..30], &text[30..]);

    let invite = parse(&wrapped).expect("a wrapped line is still an invite");
    assert_eq!(invite.key, k);
    assert_eq!(
        invite.target,
        Target::Server(format!("rooms.example.org:{DEFAULT_PORT}"))
    );
}

#[test]
fn letters_people_confuse_are_still_understood_in_an_invite() {
    // The key alphabet has no O precisely because it is mistaken for zero, and
    // the key parser already forgives that. An invite must not undo it.
    let k = key();
    let mistyped = format!("{}@rooms.example.org", k.to_text().replace('0', "O"));

    let invite = parse(&mistyped).expect("an O for a zero is not a different key");
    assert_eq!(invite.key, k);
}

/* -------------------------------------------------------------- judgement -- */

#[test]
fn a_machine_on_this_network_is_an_address_rather_than_a_server() {
    // Nobody runs a public rendezvous server on 192.168.1.20: that is
    // somebody's neighbour's machine, typed out or copied off the discovered
    // list, and sending a guest through an introduction to reach it would
    // take it past the local path that would have worked.
    let k = key();
    for host in [
        "192.168.1.20",
        "10.0.0.5",
        "172.16.4.4",
        "127.0.0.1",
        "169.254.9.9",
        "100.64.0.3",
        "studio.local",
        "localhost",
    ] {
        let invite = parse(&format!("{}@{host}", k.to_text())).unwrap();
        assert_eq!(
            invite.target,
            Target::Address(host.to_string()),
            "{host} should be on this network"
        );
    }
}

#[test]
fn an_address_on_this_network_keeps_only_the_port_that_was_typed() {
    // A host that finds its control port taken moves up and advertises the one
    // it got, so a number invented here would be the wrong one.
    let k = key();
    let with_port = parse(&format!("{}@192.168.1.20:45999", k.to_text())).unwrap();
    assert_eq!(
        with_port.target,
        Target::Address("192.168.1.20:45999".into())
    );

    let without = parse(&format!("{}@192.168.1.20", k.to_text())).unwrap();
    assert_eq!(without.target, Target::Address("192.168.1.20".into()));
}

#[test]
fn an_address_out_on_the_internet_is_a_server() {
    let k = key();
    let invite = parse(&format!("{}@203.0.113.5", k.to_text())).unwrap();
    assert_eq!(server_of(&invite), format!("203.0.113.5:{DEFAULT_PORT}"));
}

#[test]
fn a_server_always_comes_back_with_a_port_on_it() {
    // Whatever the caller does next needs somewhere to send a packet, and
    // having to remember the default in two places is how they disagree.
    let k = key();
    for host in ["rooms.example.org", "203.0.113.5", "[2001:db8::1]"] {
        let invite = parse(&format!("{}@{host}", k.to_text())).unwrap();
        let server = server_of(&invite);
        assert!(
            server.ends_with(&format!(":{DEFAULT_PORT}")),
            "{host} came back as {server}"
        );
    }
}

#[test]
fn the_colons_in_an_address_are_not_mistaken_for_a_port() {
    let k = key();
    let bracketed = parse(&format!("{}@[2001:db8::1]:9001", k.to_text())).unwrap();
    assert_eq!(server_of(&bracketed), "[2001:db8::1]:9001");

    // Written without brackets there is no port to take off the end, so the
    // whole thing is the address.
    let bare = parse(&format!("{}@2001:db8::1", k.to_text())).unwrap();
    assert_eq!(server_of(&bare), format!("[2001:db8::1]:{DEFAULT_PORT}"));
}

#[test]
fn an_invite_never_prints_the_key_it_carries() {
    // A secret that reaches a log file is not a secret, and `Debug` is exactly
    // how that happens.
    let k = key();
    let invite = parse(&to_text(&k, Some("rooms.example.org"))).unwrap();
    let shown = format!("{invite:?}");

    assert!(shown.contains("RoomKey(hidden)"), "{shown}");
    assert!(!shown.contains(&k.to_text()[..8]), "{shown}");
}

/* -------------------------------------------------------------- refusals -- */

#[test]
fn an_empty_invite_says_what_an_invite_looks_like() {
    // There is nothing to guess from, so the only useful answer is a
    // description of the thing they were meant to paste.
    for nothing in ["", "   ", "\n\n", "\"\"", "<>"] {
        let e = refusal(nothing);
        assert!(e.contains("room key"), "{nothing:?} gave {e}");
        assert!(e.contains('@'), "{nothing:?} gave {e}");
    }
}

#[test]
fn something_that_is_not_a_key_is_refused_as_a_key() {
    // The key parser already explains this well; the invite must pass that
    // explanation on rather than replacing it with one of its own.
    for bad in ["hello", "not-a-room-key", "ZZZZZ-ZZZZZ"] {
        assert!(refusal(bad).contains("room key"), "{bad}");
    }
    assert!(refusal("!!!!!@rooms.example.org").contains("not part of a room key"));
}

#[test]
fn an_at_sign_with_nothing_after_it_is_refused() {
    let k = key();
    for text in [
        format!("{}@", k.to_text()),
        format!("{}@   ", k.to_text()),
        "@".to_string(),
    ] {
        let e = refusal(&text);
        assert!(e.contains("nothing after it"), "{text:?} gave {e}");
    }
}

#[test]
fn a_server_with_no_key_in_front_of_it_is_refused() {
    let e = refusal("@rooms.example.org");
    assert!(e.contains("no room key"), "{e}");
    // The half that was understood is repeated back, so it is obvious which
    // half went missing.
    assert!(e.contains("rooms.example.org"), "{e}");
}

#[test]
fn more_than_one_at_sign_is_refused_rather_than_guessed_at() {
    // Two invites pasted over each other. Quietly taking the second would join
    // the wrong room, which is worse than saying no.
    let k = key();
    let e = refusal(&format!("{}@a.example.org@b.example.org", k.to_text()));
    assert!(e.contains('@'), "{e}");
    assert!(e.contains('2'), "the count is the useful part: {e}");
}

#[test]
fn a_space_in_the_middle_of_the_server_is_refused() {
    let k = key();
    for host in ["rooms example.org", "rooms.example.org junk"] {
        let e = refusal(&format!("{}@{host}", k.to_text()));
        assert!(e.contains("space"), "{host:?} gave {e}");
        assert!(e.contains(host), "{host:?} gave {e}");
    }
}

#[test]
fn punctuation_from_around_the_invite_is_not_part_of_the_server() {
    // Stripped from the ends, where it belongs; refused in the middle, where
    // it means the paste took in some of the message around the invite.
    let k = key();
    for host in [
        "rooms.example.org\"",
        "rooms\".example.org",
        "<rooms.example.org",
    ] {
        let text = format!("{}@{host}", k.to_text());
        match parse(&text) {
            Ok(invite) => assert_eq!(
                server_of(&invite),
                format!("rooms.example.org:{DEFAULT_PORT}"),
                "{host:?} was accepted as something else"
            ),
            Err(e) => assert!(e.contains("punctuation"), "{host:?} gave {e}"),
        }
    }
}

#[test]
fn a_port_that_is_not_a_port_is_refused_by_name() {
    let k = key();
    for port in ["", "0", "http", "99999", "-1", "80.5"] {
        let e = refusal(&format!("{}@rooms.example.org:{port}", k.to_text()));
        assert!(e.contains("port"), "{port:?} gave {e}");
        assert!(e.contains(port), "{port:?} gave {e}");
    }
}

#[test]
fn an_address_that_is_missing_its_server_is_refused() {
    let k = key();
    let e = refusal(&format!("{}@:45780", k.to_text()));
    assert!(e.contains("no server"), "{e}");
}

/* ------------------------------------------------------------------ junk -- */

#[test]
fn nothing_ever_panics() {
    // An invite arrives from a chat window, so it is whatever somebody
    // happened to select. Every one of these must come back as an invite or as
    // a sentence, and never as a crash.
    let k = key();
    let good = to_text(&k, Some("rooms.example.org"));

    let mut hostile: Vec<String> = vec![
        String::new(),
        "@".into(),
        "@@".into(),
        "@@@@@@@@".into(),
        ":".into(),
        "::::::".into(),
        "[".into(),
        "[]".into(),
        "[]:".into(),
        "[::1".into(),
        "[::1]".into(),
        "[::1]:".into(),
        "[::1]:0".into(),
        "[::1]junk".into(),
        "-".repeat(500),
        "@".repeat(500),
        "\u{0}".into(),
        "\u{feff}".into(),
        "caf\u{e9}.example.org".into(),
        format!("{good}\u{0}"),
        format!("{good}:"),
        format!("{good}::::"),
        format!("{good}@"),
        format!("{}@{}", good, "x".repeat(5_000)),
        format!("\"<'{good}'>\""),
    ];

    // The same crude sweep the packet decoder gets: random strings over an
    // alphabet chosen to hit every branch, not merely to be unprintable.
    let mut state = 0x9e37_79b9u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let alphabet: Vec<char> = "@:.[]-\"' \t\n0OIl1ZKQ7abz\u{e9}\u{0}".chars().collect();
    for _ in 0..2_000 {
        let len = (next() as usize) % 80;
        hostile.push(
            (0..len)
                .map(|_| alphabet[(next() as usize) % alphabet.len()])
                .collect(),
        );
    }

    for text in &hostile {
        if let Ok(invite) = parse(text) {
            // Anything accepted must survive being written down and read back,
            // because that is the only thing callers do with it.
            let server = match &invite.target {
                Target::Server(s) => Some(s.clone()),
                Target::Address(a) => Some(a.clone()),
                Target::Unspecified => None,
            };
            let again = to_text(&invite.key, server.as_deref());
            assert!(
                parse(&again).is_ok(),
                "{text:?} became {again:?}, which no longer parses"
            );
        }
    }

    // And the other direction: a server the caller made up is written out
    // rather than mangled or panicked over.
    for server in ["", " ", ":", "[", "[::1]:45780", "rooms.example.org:45780x"] {
        let _ = to_text(&k, Some(server));
    }
}

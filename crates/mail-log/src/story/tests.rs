//! With what a real mail server reported while messages went in all directions.

use proptest::prelude::*;
use serde_json::{Value, json};

use super::*;
use crate::event;

const RECORDED: &str = include_str!("../../tests/recorded.jsonl");
const NODE: Uuid = Uuid::from_u128(1);
/// The customers of one.test and two.test.
const ONE: Uuid = Uuid::from_u128(0x11);
const TWO: Uuid = Uuid::from_u128(0x12);
const ANNA: Uuid = Uuid::from_u128(0x21);
const BOB: Uuid = Uuid::from_u128(0x22);
const FULL: Uuid = Uuid::from_u128(0x23);
const CARLA: Uuid = Uuid::from_u128(0x24);
const TEAM: Uuid = Uuid::from_u128(0x31);
const HIDDEN: &str = "resellermail-list-31@one.test";
const FORWARD: Uuid = Uuid::from_u128(0x32);

fn known() -> Directory {
    let (one, two) = (Uuid::from_u128(0x41), Uuid::from_u128(0x42));
    let holder = |id, customer, domain| Holder {
        id,
        customer,
        domain,
    };
    let people = [
        (2, "anna@one.test", holder(ANNA, ONE, one)),
        (2, "info@one.test", holder(ANNA, ONE, one)),
        (3, "bob@one.test", holder(BOB, ONE, one)),
        (3, "bob+news@one.test", holder(BOB, ONE, one)),
        (4, "full@one.test", holder(FULL, ONE, one)),
        (5, "carla@two.test", holder(CARLA, TWO, two)),
    ];
    let list = |id, members: &[Uuid], to: &str| {
        Place::List(Arc::new(List {
            id,
            customer: ONE,
            members: members.iter().copied().collect(),
            destinations: HashSet::from([to.to_owned()]),
            everyone: None,
        }))
    };
    let team = list(TEAM, &[BOB, CARLA], "ext@foreign.example");
    let forward = list(FORWARD, &[BOB], "gone@foreign.example");
    Directory {
        accounts: people
            .iter()
            .map(|(n, _, holder)| (*n, holder.clone()))
            .collect(),
        closed: HashSet::new(),
        places: people
            .into_iter()
            .map(|(_, address, holder)| (address.to_owned(), Place::Mailbox(holder)))
            .chain([
                ("team@one.test".to_owned(), team),
                ("fwd@one.test".to_owned(), forward),
            ])
            .collect(),
        domains: HashMap::from([
            ("one.test".to_owned(), (one, ONE)),
            ("two.test".to_owned(), (two, TWO)),
        ]),
        left: HashMap::new(),
        hidden: HashMap::from([(HIDDEN.to_owned(), "team@one.test".to_owned())]),
    }
}

fn recorded() -> Vec<Vec<Event>> {
    RECORDED
        .lines()
        .map(|line| event::read(line.as_bytes()).unwrap())
        .collect()
}

type Rows = BTreeMap<Uuid, Row>;

/// Batch after batch, with what the database keeps in between.
fn told(batches: &[Vec<Event>]) -> Rows {
    let known = known();
    let (mut rows, mut unproven, mut lists) = (Rows::new(), BTreeMap::new(), HashMap::new());
    for batch in batches {
        let mut story = Story::new(NODE, &known, rows, unproven, lists);
        story.tell(batch);
        let mut names: HashMap<i64, Vec<Named>> = HashMap::new();
        for (span, at, address) in story.lists() {
            names
                .entry(span)
                .or_default()
                .push((*at, address.to_owned()));
        }
        lists = names;
        unproven = std::mem::take(&mut story.unproven);
        unproven.retain(|key, _| !story.proven.contains(key));
        rows = story.rows;
    }
    rows
}

fn show(row: &Row) -> (Direction, &str, &str, State) {
    let sender = row.sender.as_deref().unwrap_or("-");
    (row.direction, sender, &row.recipient, row.fate.state)
}

/// Of the message that this mail server took at this time.
fn at<'a>(rows: &'a Rows, clock: &str, holder: Uuid) -> Vec<&'a Row> {
    let of = |id: &Uuid| {
        let time = time_of(queue_id_of(*id)).unwrap().time();
        let (hour, minute, second) = (time.hour(), time.minute(), time.second());
        format!("{hour:02}:{minute:02}:{second:02}") == clock
    };
    let mut found: Vec<&Row> = rows
        .iter()
        .filter(|(id, row)| row.holder == holder && of(id))
        .map(|(_, row)| row)
        .collect();
    found.sort_by(|a, b| a.recipient.cmp(&b.recipient));
    found
}

#[test]
fn numbers_of_messages_are_times() {
    let id = 347_948_155_595_128_832;
    let time = time_of(id).unwrap();
    assert_eq!(time.unix_timestamp(), 1_798_194_609);
    assert!(queue_id_at(time) <= id && id < queue_id_at(time + Duration::milliseconds(1)));
    assert_eq!(queue_id_at(OffsetDateTime::UNIX_EPOCH), 0);
}

#[test]
fn one_message_to_three_customers() {
    use Direction::{Received, Sent};
    let rows = told(&recorded());
    let mut sent = at(&rows, "10:30:12", ANNA);
    // And a notice that one address does not exist.
    let notice = sent.remove(0);
    assert_eq!(
        show(notice),
        (Received, "-", "anna@one.test", State::Delivered)
    );
    let shown: Vec<_> = sent.iter().map(|row| show(row)).collect();
    let to = |address, state| (Sent, "anna@one.test", address, state);
    assert_eq!(
        shown,
        [
            to("bob@one.test", State::Delivered),
            to("carla@two.test", State::Delivered),
            to("gone@foreign.example", State::Refused),
            to("grey@foreign.example", State::Expired),
            to("ok@foreign.example", State::Delivered),
        ]
    );
    let gone = sent[2].fate.why.as_ref().unwrap();
    assert_eq!(
        (gone.reason, gone.code, gone.answer.as_deref()),
        (Reason::NoSuchAddress, Some(550), Some("No such user here"))
    );
    assert_eq!(sent[0].fate.other_server, Some(false));
    assert_eq!(sent[4].fate.other_server, Some(true));
    let refused = sent.iter().filter(|row| row.fate.state == State::Refused);
    assert!(refused.map(|row| row.fate.other_server).eq([Some(true)]));
    // Everybody else sees one line, about nobody but themselves.
    for (holder, customer, address) in [(BOB, ONE, "bob@one.test"), (CARLA, TWO, "carla@two.test")]
    {
        let own = at(&rows, "10:30:12", holder);
        assert_eq!(own.len(), 1);
        assert_eq!(
            show(own[0]),
            (Received, "anna@one.test", address, State::Delivered)
        );
        assert_eq!((own[0].customer, &own[0].fate.why), (customer, &None));
    }
}

#[test]
fn another_customer_never_learns_more_than_its_own_line() {
    let rows = told(&recorded());
    for row in rows.values() {
        let own = if row.holder == CARLA { TWO } else { ONE };
        assert_eq!(row.customer, own, "{row:?}");
        if row.direction == Direction::Received {
            let why = row.fate.why.as_ref();
            assert!(why.is_none_or(|why| why.answer.is_none()), "{row:?}");
            assert_eq!(row.fate.other_server, None);
            if own == TWO {
                let named = ["carla@two.test", "team@one.test"];
                assert!(named.contains(&row.recipient.as_str()), "{row:?}");
            }
        }
    }
}

#[test]
fn a_forged_sender_accuses_nobody() {
    let rows = told(&recorded());
    // From outside, with the address of anna.
    assert!(at(&rows, "10:31:51", ANNA).is_empty());
    let got = at(&rows, "10:31:51", BOB);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].direction, Direction::Received);
}

#[test]
fn an_alias_belongs_to_its_mailbox() {
    let rows = told(&recorded());
    let sent = at(&rows, "10:31:17", ANNA);
    assert_eq!(sent.len(), 1);
    let expected = (
        Direction::Sent,
        "info@one.test",
        "carla@two.test",
        State::Delivered,
    );
    assert_eq!(show(sent[0]), expected);
}

#[test]
fn members_of_a_list_are_only_shown_to_its_owner() {
    use Direction::{PassedOn, Received, Sent};
    let rows = told(&recorded());
    let sent = at(&rows, "10:32:00", ANNA);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        show(sent[0]),
        (Sent, "anna@one.test", "team@one.test", State::ToList)
    );
    let passed = at(&rows, "10:32:00", TEAM);
    let to: Vec<_> = passed
        .iter()
        .map(|row| (row.direction, row.recipient.as_str()))
        .collect();
    assert_eq!(
        to,
        [
            (PassedOn, "bob@one.test"),
            (PassedOn, "carla@two.test"),
            (PassedOn, "ext@foreign.example")
        ]
    );
    let through = |row: &&Row| row.list.as_deref() == Some("team@one.test");
    assert!(passed.iter().all(through));
    // A member sees that it came through the list.
    let carla = at(&rows, "10:32:00", CARLA);
    assert_eq!(
        show(carla[0]),
        (Received, "anna@one.test", "team@one.test", State::Delivered)
    );
}

#[test]
fn a_forwarding_address_shows_what_the_other_server_said() {
    let rows = told(&recorded());
    let passed = at(&rows, "10:34:45", FORWARD);
    let shown: Vec<_> = passed.iter().map(|row| show(row)).collect();
    let to = |address, state| {
        (
            Direction::PassedOn,
            "friend@foreign.example",
            address,
            state,
        )
    };
    assert_eq!(
        shown,
        [
            to("bob@one.test", State::Delivered),
            to("gone@foreign.example", State::Refused)
        ]
    );
    assert_eq!(at(&rows, "10:34:45", BOB)[0].recipient, "fwd@one.test");
}

#[test]
fn a_rule_that_sends_on_is_no_mystery() {
    let rows = told(&recorded());
    let carla = at(&rows, "10:33:50", CARLA);
    let of = |direction| carla.iter().find(|row| row.direction == direction).unwrap();
    // Accepted, but not in the mailbox.
    assert_eq!(of(Direction::Received).fate.state, State::Sorted);
    let sent = of(Direction::Sent);
    assert!(sent.automatic);
    assert_eq!(sent.recipient, "gone@foreign.example");
    assert_eq!(sent.fate.state, State::Refused);
}

#[test]
fn a_full_mailbox_and_junk() {
    let rows = told(&recorded());
    let full = at(&rows, "10:31:54", FULL);
    let why = full[0].fate.why.as_ref().unwrap();
    assert_eq!(why.reason, Reason::MailboxFull);
    assert!(rows.values().any(|row| row.fate.state == State::Junk));
}

/// Without the message itself, only whoever got it is told.
/// A domain leaves this server while a message waits for it: whatever is reported first, only the
/// entry of the new server is shown, and only if that one took the message.
#[test]
fn mail_that_is_passed_on_to_the_new_server() {
    let id = queue_id_at(OffsetDateTime::from_unix_timestamp(1_798_200_000).unwrap());
    let report = |kind: &str, to: Value, seconds: i64, more: Value| {
        let at = OffsetDateTime::from_unix_timestamp(1_798_200_000 + seconds).unwrap();
        let at = at.format(&time::format_description::well_known::Rfc3339);
        let mut data =
            json!({"queueId": id, "spanId": 7, "from": "friend@foreign.example", "to": to});
        data.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let batch =
            json!({"events": [{"id": "1", "type": kind, "createdAt": at.unwrap(), "data": data}]});
        event::read(batch.to_string().as_bytes()).unwrap().remove(0)
    };
    let queued = report(
        "queue.message-queued",
        json!(["anna@one.test", "carla@two.test"]),
        0,
        json!({}),
    );
    let there = json!({"hostname": "mail2.platform.test", "queueName": "remote", "code": 250,
                       "details": "Unexpected response for RCPT TO:<anna@one.test>: Code: 451, Enhanced code: 4.3.0, Message: later"});
    let later = report(
        "delivery.dsn-temp-fail",
        json!("anna@one.test"),
        5,
        there.clone(),
    );
    let taken = report(
        "delivery.dsn-success",
        json!("anna@one.test"),
        9,
        there.clone(),
    );
    let mut no = there;
    no["details"] = json!(
        "Unexpected response for RCPT TO:<anna@one.test>: Code: 550, Enhanced code: 5.1.1, Message: no"
    );
    let refused = report("delivery.dsn-perm-fail", json!("anna@one.test"), 9, no);
    let here = known();
    let mut gone = known();
    for (address, place) in here.places.clone() {
        if let ("one.test", Place::Mailbox(holder)) = (address.rsplit_once('@').unwrap().1, place) {
            gone.places.remove(&address);
            gone.left.insert(address, holder);
        }
    }
    let told = |reports: &[(&Directory, &Event)]| {
        let mut rows = Rows::new();
        for (known, event) in reports {
            let mut story = Story::new(NODE, known, rows, BTreeMap::new(), HashMap::new());
            story.tell(std::slice::from_ref(event));
            rows = story.rows;
        }
        let of = |holder| rows.values().find(|row| row.holder == holder).cloned();
        assert_eq!(rows.len(), 1 + usize::from(of(CARLA).is_some()));
        if let Some(carla) = of(CARLA) {
            assert_eq!(carla.fate.state, State::Waiting);
        }
        of(ANNA).unwrap()
    };
    // Before and after our own tables know that it has left.
    for known in [&here, &gone] {
        for reports in [
            [(&here, &queued), (known, &later), (known, &taken)],
            [(known, &taken), (known, &later), (&here, &queued)],
            [(known, &later), (known, &taken), (known, &later)],
        ] {
            let row = told(&reports);
            assert_eq!(
                (row.fate.state, row.fate.other_server),
                (State::Delivered, Some(true))
            );
        }
        let row = told(&[(&here, &queued), (known, &later)]);
        assert_eq!(
            (row.fate.state, row.fate.other_server),
            (State::Delayed, None)
        );
        // Nobody else has an entry of this one.
        let row = told(&[(&here, &queued), (known, &refused)]);
        assert_eq!(
            (row.fate.state, row.fate.other_server),
            (State::Refused, None)
        );
        assert!(row.fate.why.is_some_and(|why| why.answer.is_none()));
    }
}

#[test]
fn a_lost_report_about_the_message() {
    let mut batches = recorded();
    for batch in &mut batches {
        batch.retain(|event| !event.kind.ends_with("-queued"));
    }
    let rows = told(&batches);
    assert!(
        rows.values()
            .all(|row| row.direction == Direction::Received)
    );
    assert_eq!(at(&rows, "10:30:12", CARLA)[0].fate.state, State::Delivered);
    // It comes later, as the server sends a batch again.
    batches.extend(recorded());
    assert_eq!(differences(&told(&batches), &told(&recorded())), []);
}

/// All that somebody can see.
fn differences(a: &Rows, b: &Rows) -> Vec<(Option<Row>, Option<Row>)> {
    let ids: BTreeSet<&Uuid> = a.keys().chain(b.keys()).collect();
    ids.into_iter()
        .map(|id| (a.get(id).cloned(), b.get(id).cloned()))
        .filter(|(a, b)| a != b)
        .collect()
}

#[test]
fn hostile_reports_do_no_harm() {
    let queued = |to: Value| {
        json!({"type": "queue.message-queued", "createdAt": "2026-12-25T10:30:12Z",
               "data": {"queueId": 5, "from": "a@b.example", "to": to}})
    };
    let events = json!({"events": [
        queued(json!([])),
        queued(json!({"a": 1})),
        queued(json!(["", "@", "a@", "x\u{0}@one.test", "BOB@one.test"])),
        {"type": "queue.message-queued", "createdAt": "never", "data": {}},
        {"type": "delivery.dsn-success", "createdAt": "2026-12-25T10:30:12Z"},
        {"type": "delivery.dsn-perm-fail", "createdAt": "2026-12-25T10:30:12Z",
         "data": {"queueId": "x", "to": "bob@one.test", "details": 5, "total": -1}},
        7
    ]});
    let events = event::read(events.to_string().as_bytes()).unwrap();
    let rows = told(&[events]);
    let to: Vec<_> = rows.values().map(|row| row.recipient.as_str()).collect();
    assert_eq!(to, ["bob@one.test"]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// As the server sends them again after a failure.
    #[test]
    fn any_order_and_repetition(
        order in Just((0..91usize).collect::<Vec<_>>()).prop_shuffle(),
        again in prop::collection::vec(0..91usize, 0..40),
    ) {
        let all = recorded();
        prop_assert_eq!(all.len(), 91);
        let batches: Vec<_> = order.iter().chain(&again).map(|n| all[*n].clone()).collect();
        prop_assert_eq!(differences(&told(&batches), &told(&all)), []);
    }

    /// As its threads report them.
    #[test]
    fn any_order_inside_a_batch(
        seed in Just((0..400usize).collect::<Vec<_>>()).prop_shuffle(),
    ) {
        let mut all = recorded();
        for batch in &mut all {
            let mut numbered: Vec<_> = seed.iter().copied().zip(batch.drain(..)).collect();
            numbered.sort_by_key(|(n, _)| *n);
            batch.extend(numbered.into_iter().map(|(_, event)| event));
        }
        prop_assert_eq!(differences(&told(&all), &told(&recorded())), []);
    }
}

/// Found in the security review of phase 12. Somebody lets a forwarding address of his own lead
/// to a list of another customer, and the mail server names all members when it takes a message.
#[test]
fn a_way_into_a_list_of_somebody_else_does_not_name_its_members() {
    let mut known = known();
    let way = List {
        id: Uuid::from_u128(0x33),
        customer: TWO,
        members: HashSet::new(),
        destinations: HashSet::from(["team@one.test".to_owned()]),
        everyone: None,
    };
    let way = Place::List(Arc::new(way));
    known.places.insert("way@two.test".to_owned(), way);
    let event = |id: &str, kind: &str, data: Value| json!({"id": id, "createdAt": "2026-12-25T10:32:00Z", "type": kind, "data": data});
    let span = 347_948_386_806_151_168_u64;
    let batch = json!({"events": [
        event("1", "smtp.rcpt-to", json!({"spanId": span, "to": "way@two.test",
            "listenerId": "smtp", "localPort": 25, "remoteIp": "10.231.7.1"})),
        event("2", "queue.message-queued", json!({"spanId": span,
            "queueId": 347_948_386_879_545_344_u64, "from": "friend@foreign.example",
            "to": ["ext@foreign.example", "bob@one.test"], "size": 198,
            "listenerId": "smtp", "localPort": 25, "remoteIp": "10.231.7.1"})),
    ]});
    let batch = event::read(batch.to_string().as_bytes()).unwrap();
    let mut story = Story::new(NODE, &known, Rows::new(), BTreeMap::new(), HashMap::new());
    story.tell(&batch);
    let shown: Vec<_> = story
        .rows
        .values()
        .filter(|row| row.customer == TWO)
        .collect();
    assert!(!shown.is_empty(), "the owner sees that something came");
    for row in shown {
        assert_eq!(row.recipient, "team@one.test", "{row:?}");
    }
}

/// Everything that customer TWO sees, after an address of his that leads to `destination`
/// took a message for these. `named` is what the connection or the filter said, and one of the
/// recipients then refuses it.
fn seen_by_two(kind: &str, named: Value, from: &str, destination: &str, to: &[&str]) -> Vec<Row> {
    let mut known = known();
    known.places.insert(
        "way@two.test".to_owned(),
        Place::List(Arc::new(List {
            id: Uuid::from_u128(0x33),
            customer: TWO,
            destinations: HashSet::from([destination.to_owned()]),
            ..List::default()
        })),
    );
    let event = |id: &str, kind: &str, data: Value| json!({"id": id, "createdAt": "2026-12-25T10:32:00Z", "type": kind, "data": data});
    let queue = 347_948_386_879_545_344_u64;
    let said = "Unexpected response for RCPT TO:<ext@foreign.example>: Code: 550, Enhanced code: 5.1.1, Message: ext@foreign.example is unknown";
    let queued = if kind == "smtp.rcpt-to" {
        "queue.authenticated-message-queued"
    } else {
        "queue.autogenerated-queued"
    };
    let batch = json!({"events": [
        event("1", kind, named),
        event("2", queued, json!({"queueId": queue, "from": from, "to": to, "size": 198})),
        event("3", "delivery.dsn-perm-fail", json!({"queueId": queue, "from": from,
            "to": "ext@foreign.example", "hostname": "mx.foreign.example", "details": said})),
    ]});
    let batch = event::read(batch.to_string().as_bytes()).unwrap();
    let mut story = Story::new(NODE, &known, Rows::new(), BTreeMap::new(), HashMap::new());
    story.tell(&batch);
    let rows = story.rows.into_values();
    rows.filter(|row| row.customer == TWO && row.direction != Direction::Received)
        .collect()
}

/// By the webmail, which names no connection, and by the filter of a person.
#[test]
fn nobody_behind_an_address_of_somebody_else_is_shown() {
    let behind = ["ext@foreign.example", "bob@one.test"];
    for kind in ["smtp.rcpt-to", "sieve.send-message"] {
        for (named, destination) in [
            ("way@two.test", "team@one.test"),
            // The platform does not know this one any more.
            ("way@two.test", "former@one.test"),
            ("team@one.test", "x@y.example"),
            ("former@one.test", "x@y.example"),
        ] {
            let named = json!({"to": named});
            let rows = seen_by_two(kind, named, "carla@two.test", destination, &behind);
            for row in &rows {
                let text = format!("{row:?}");
                assert!(!behind.iter().any(|name| text.contains(name)), "{text}");
                assert_eq!(row.fate.state, State::ToList, "{text}");
            }
        }
    }
    let rows = seen_by_two(
        "smtp.rcpt-to",
        json!({"to": "way@two.test"}),
        "carla@two.test",
        "team@one.test",
        &behind,
    );
    let mut shown: Vec<_> = rows
        .iter()
        .map(|row| (row.direction.as_str(), row.recipient.as_str()))
        .collect();
    shown.sort_unstable();
    assert_eq!(
        shown,
        [("passed_on", "team@one.test"), ("sent", "way@two.test")]
    );
}

#[test]
fn a_list_is_shown_by_the_name_that_people_know() {
    let mut batches = recorded();
    let plain = told(&batches);
    let mut changed = 0;
    let named = r#""to":"team@one.test""#;
    for (batch, line) in batches.iter_mut().zip(RECORDED.lines()) {
        let mut line: Value = serde_json::from_str(line).unwrap();
        for event in line["events"].as_array_mut().unwrap() {
            if event["type"] == "smtp.rcpt-to" && event.to_string().contains(named) {
                event["data"]["to"] = json!(HIDDEN);
                changed += 1;
            }
        }
        *batch = event::read(line.to_string().as_bytes()).unwrap();
    }
    assert!(changed > 0);
    assert_eq!(differences(&told(&batches), &plain), []);
}

#[test]
fn a_refusal_by_a_rule_stands_in_the_log_of_those_it_concerns() {
    use Direction::{PassedOn, Received, Sent};
    let refused = |text: &str| {
        let text = format!("550 5.7.1 {text}");
        let event = json!({"type": "sieve.action-reject", "createdAt": "2026-12-25T10:30:12Z",
            "data": {"script": "resellermail", "spanId": 7, "details": text}});
        let body = json!({"events": [event]}).to_string();
        // The same batch twice, as after an answer that was lost.
        let batch = event::read(body.as_bytes()).unwrap();
        let rows = told(&[batch.clone(), batch]);
        rows.into_values()
            .map(|row| {
                let why = row.fate.why.as_ref().unwrap();
                // As the database wants it.
                assert!(why.code.is_none() && why.answer.is_none());
                let reason = why.reason.as_str();
                let customer = row.customer;
                let (direction, sender, recipient, state) = show(&row);
                assert_eq!(state, State::Refused);
                (
                    direction,
                    sender.to_owned(),
                    recipient.to_owned(),
                    customer,
                    reason,
                )
            })
            .collect::<HashSet<_>>()
    };
    let row = |direction, sender: &str, to: &str, customer, reason: Reason| {
        (
            direction,
            sender.to_owned(),
            to.to_owned(),
            customer,
            reason.as_str(),
        )
    };
    let (eve, anna, carla) = ("eve@bad.example", "anna@one.test", "carla@two.test");
    let blocked = "The organisation of the recipient does not accept mail from you.";
    let why = Reason::RuleBlockedSender;
    assert_eq!(
        refused(&format!("{blocked} (from <{eve}> to <{anna}>)")),
        HashSet::from([row(Received, eve, anna, ONE, why)])
    );
    // A forged sender of ours is no proof.
    assert_eq!(
        refused(&format!("{blocked} (from <{carla}> to <{anna}>)")),
        HashSet::from([row(Received, carla, anna, ONE, why)])
    );
    assert_eq!(
        refused(&format!("{blocked} (sent by <{carla}> to <{anna}>)")),
        HashSet::from([
            row(Received, carla, anna, ONE, why),
            row(Sent, carla, anna, TWO, why)
        ])
    );
    // Nobody hears the hidden name of a list.
    assert_eq!(
        refused(&format!("{blocked} (from <{eve}> to <{HIDDEN}>)")),
        HashSet::from([row(PassedOn, eve, "team@one.test", ONE, why)])
    );
    // The other company has nothing to do with the rules of the sender.
    let files = "Files of this kind are not accepted here: x.exe";
    assert_eq!(
        refused(&format!("{files} (sent by <{anna}> to <{carla}>)")),
        HashSet::from([row(Sent, anna, carla, ONE, Reason::RuleAttachment)])
    );
    assert!(refused("Something else.").is_empty());
}

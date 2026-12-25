//! Redis stops, hangs and comes back. Everybody can go on, and nobody can try more often.

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};

use crate::world::{PASSWORD, World, random_ip};

const WRONG: &str = "wrong-password-x";
/// As in `limits.rs`: 30 sign-ins in five minutes, half of it without Redis.
const SIGN_INS: usize = 30;
/// Then the API asks Redis again.
const PAUSE: Duration = Duration::from_millis(5_200);

const WORKS: u8 = 0;
const STOPPED: u8 = 1;
const HANGS: u8 = 2;

/// The way to the Redis of the tests, which others use at the same time.
struct Way {
    address: SocketAddr,
    state: Arc<AtomicU8>,
}

impl Way {
    async fn open() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(AtomicU8::new(WORKS));
        let now = Arc::clone(&state);
        let real = std::env::var("TEST_REDIS_URL").unwrap();
        let real = real.trim_start_matches("redis://").replace("/0", "");
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if now.load(Ordering::SeqCst) == STOPPED {
                    continue;
                }
                let server = TcpStream::connect(&real).await.unwrap();
                tokio::spawn(pass_on(client, server, Arc::clone(&now)));
            }
        });
        Self { address, state }
    }

    async fn world(&self) -> World {
        let url = format!("redis://{}/", self.address);
        World::with_redis(redis::Client::open(url).unwrap()).await
    }

    fn set(&self, state: u8) {
        self.state.store(state, Ordering::SeqCst);
    }
}

async fn pass_on(client: TcpStream, server: TcpStream, state: Arc<AtomicU8>) {
    let mut both = [client, server];
    let mut buffer = [0; 4096];
    loop {
        match state.load(Ordering::SeqCst) {
            STOPPED => return,
            WORKS => {
                for from in 0..2 {
                    match both[from].try_read(&mut buffer) {
                        Ok(0) => return,
                        Ok(length) => {
                            let to = &mut both[1 - from];
                            tokio::io::AsyncWriteExt::write_all(to, &buffer[..length])
                                .await
                                .unwrap();
                        }
                        Err(_) => {}
                    }
                }
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// The answers to so many wrong passwords, each for another account.
async fn attempts(w: &World, number: usize) -> Vec<u16> {
    let mut answers = Vec::new();
    for _ in 0..number {
        let email = format!("{}@example.com", uuid::Uuid::new_v4());
        let body = json!({"email": email, "password": WRONG});
        let reply = w.post("/api/v1/auth/login", body).from(w.ip).send().await;
        answers.push(reply.status.as_u16());
    }
    answers
}

fn tried(answers: &[u16]) -> usize {
    assert!(
        answers.iter().all(|answer| [401, 429].contains(answer)),
        "{answers:?}"
    );
    answers.iter().filter(|answer| **answer == 401).count()
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_redis_people_sign_in_and_nobody_can_guess_for_ever() {
    let way = Way::open().await;
    way.set(STOPPED);
    let w = way.world().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let reply = w.login(&user.email, PASSWORD).await.expect(200);
    let me = w.get("/api/v1/me").token(&reply.token()).send().await;
    me.expect(200);
    w.refresh(&reply.cookie().unwrap()).await.expect(200);
    w.post("/api/v1/auth/password/forgot", json!({"email": user.email}))
        .send()
        .await
        .expect(202);

    // One was the sign-in above.
    let answers = attempts(&w, 2 * SIGN_INS).await;
    assert_eq!(tried(&answers), SIGN_INS / 2 - 1);
    let refused = w.login(&user.email, PASSWORD).await;
    assert!(refused.headers.contains_key("retry-after"));
    refused.expect_error(429, "RATE_LIMITED");
    // Others are not hindered.
    let body = json!({"email": user.email, "password": PASSWORD});
    let other = w.post("/api/v1/auth/login", body).from(random_ip());
    other.send().await.expect(200);
}

/// One account from many addresses: the delay after failures is in PostgreSQL.
#[tokio::test]
#[ignore = "needs services"]
async fn without_redis_one_account_is_still_protected() {
    let way = Way::open().await;
    way.set(STOPPED);
    let w = way.world().await;
    let user = w.tree().await.customer_admin;
    let mut answers = Vec::new();
    for _ in 0..12 {
        let body = json!({"email": user.email, "password": WRONG});
        let call = w.post("/api/v1/auth/login", body).from(random_ip());
        answers.push(call.send().await.status.as_u16());
    }
    assert_eq!(tried(&answers), 5, "{answers:?}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_redis_that_comes_and_goes_gives_no_attempts_away() {
    let way = Way::open().await;
    let w = way.world().await;
    assert_eq!(tried(&attempts(&w, SIGN_INS - 5).await), SIGN_INS - 5);
    // More than half are used up, so nothing is left of the half.
    way.set(STOPPED);
    assert_eq!(tried(&attempts(&w, 10).await), 0);
    way.set(WORKS);
    tokio::time::sleep(PAUSE).await;
    // Those that were refused meanwhile are not in Redis.
    assert_eq!(tried(&attempts(&w, 10).await), 5);
    way.set(STOPPED);
    assert_eq!(tried(&attempts(&w, 5).await), 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_redis_that_hangs_costs_one_request_a_second_and_the_others_nothing() {
    let way = Way::open().await;
    let w = way.world().await;
    let user = w.tree().await.customer_admin;
    let token = w.login(&user.email, PASSWORD).await.expect(200).token();
    way.set(HANGS);
    let mut times = Vec::new();
    for _ in 0..20 {
        let began = Instant::now();
        let list = w.get("/api/v1/users").token(&token).send().await;
        assert_eq!(list.status, StatusCode::OK);
        times.push(began.elapsed());
    }
    assert!(times[0] >= Duration::from_millis(900), "{times:?}");
    let slow = times.iter().filter(|t| **t >= Duration::from_millis(900));
    assert!(slow.count() <= 2, "{times:?}");
    way.set(WORKS);
    tokio::time::sleep(PAUSE).await;
    // Redis counts again: with its own count a whole limit is there.
    assert_eq!(tried(&attempts(&w, SIGN_INS).await), SIGN_INS - 1);
}

/// A restart must not cost anybody half of a limit.
#[tokio::test]
#[ignore = "needs services"]
async fn a_restart_of_redis_between_two_requests_is_not_noticed() {
    let way = Way::open().await;
    let w = way.world().await;
    assert_eq!(tried(&attempts(&w, 20).await), 20);
    way.set(STOPPED);
    tokio::time::sleep(Duration::from_millis(50)).await;
    way.set(WORKS);
    assert_eq!(tried(&attempts(&w, 20).await), 10);
}

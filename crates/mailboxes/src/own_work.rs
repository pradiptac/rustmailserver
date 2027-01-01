//! What the owner of a mailbox did on its page, for the mail server. The API has checked who it
//! is and what is allowed; only the provisioning worker has the key to do it.
//!
//! Everything here can be repeated: a worker can die at any point, and so can the API.

use resellermail_mail_engine::{AccountRef, AccountState, MailEngine, MailError, TwoStep};
use secrecy::SecretString;
use uuid::Uuid;

use crate::own_page::KEY_SHOWN;
use crate::work::{Claimed, StepError, Worker};

/// How long the mail server takes one more app password, if nobody says that it is made.
pub(crate) const PLACE_SECONDS: f64 = 120.0;

#[derive(Default)]
pub(crate) struct OwnWork {
    /// Two-step sign-in with this attempt, or its end.
    step: Option<Step>,
    /// App passwords that go.
    removing: Vec<String>,
    /// The mail server is to take one more app password, for a moment.
    pub opens_a_place: bool,
    /// It did so before, and that ends now.
    closes: Option<Place>,
}

struct Step {
    id: Uuid,
    password: SecretString,
    new_password: bool,
    /// `None`: it ends.
    secret: Option<SecretString>,
}

struct Place {
    known: Vec<String>,
    made: Option<String>,
}

/// Binds what is sealed to the attempt that it belongs to.
pub(crate) fn sealed_for(mailbox: Uuid, attempt: Uuid) -> String {
    format!("mailbox-two-step:{mailbox}:{attempt}")
}

impl OwnWork {
    pub async fn write(
        &self,
        engine: &dyn MailEngine,
        account: &AccountRef,
    ) -> Result<(), MailError> {
        if let Some(step) = &self.step {
            match &step.secret {
                Some(secret) if step.new_password => {
                    let two_step = TwoStep::Set(secret.clone());
                    engine
                        .set_password(account, &step.password, two_step)
                        .await?;
                }
                secret => {
                    let done = engine.set_two_step(account, &step.password, secret.as_ref());
                    done.await?;
                }
            }
        }
        if !self.removing.is_empty() {
            engine.remove_app_passwords(account, &self.removing).await?;
        }
        Ok(())
    }

    /// The state was read before [`Self::write`].
    pub fn after(&self, state: &mut AccountState) {
        if let Some(step) = &self.step {
            state.two_step = step.secret.is_some();
            state.locked &= step.secret.is_none();
            if step.new_password {
                state.credentials.clear();
            }
        }
        state
            .credentials
            .retain(|one| !self.removing.contains(&one.id));
    }

    /// App passwords that came while there was a place, and are not the one that was asked for.
    /// The API perhaps died before it could tell its owner, or somebody else was faster.
    pub fn foreign(&self, state: &AccountState) -> Vec<String> {
        let Some(place) = &self.closes else {
            return Vec::new();
        };
        let ids = state.credentials.iter().map(|one| &one.id);
        ids.filter(|&id| !place.known.contains(id) && place.made.as_ref() != Some(id))
            .cloned()
            .collect()
    }
}

impl Worker {
    /// Whether it can open what the API seals. If not, an owner could not set up two-step sign-in,
    /// so nobody is locked until it can. `false`: nothing more to do now.
    pub async fn check_key(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let shown = sqlx::query!("SELECT sealed, readable FROM infrastructure.mailbox_key")
            .fetch_optional(tx.conn())
            .await?;
        if let Some(shown) = shown {
            let sealer = self.sealer.as_ref();
            let opens = sealer.is_some_and(|own| own.open(KEY_SHOWN, &shown.sealed).is_ok());
            if shown.readable != Some(opens) {
                if !opens {
                    tracing::error!(
                        "the API seals two-step sign-in with a key that is missing here: compare \
                         MAILBOXES_ENCRYPTION_KEYS of both. Until then no owner can set it up, \
                         and nobody is locked"
                    );
                }
                sqlx::query!(
                    "UPDATE infrastructure.mailbox_key SET readable = $1 WHERE sealed = $2",
                    opens,
                    shown.sealed
                )
                .execute(tx.conn())
                .await?;
            }
        }
        tx.commit().await?;
        Ok(false)
    }

    pub(crate) async fn own_work(&self, mailbox: &Claimed) -> Result<OwnWork, StepError> {
        let mut tx = self.db.begin_system().await?;
        let row = sqlx::query!(
            r#"SELECT step, step_id, sealed_secret, password_hash, new_password,
                   -- A code of the owner opens for as long as his app has it. One whose time was
                   -- over before the worker came may be half forgotten.
                   coalesce(step_until > now() - interval '1 day', false) AS "fresh!",
                   place_until IS NOT NULL AND NOT place_open AND place_until > now() AS "opens!",
                   place_until IS NOT NULL AND (place_open OR place_until <= now()) AS "closes!",
                   known, made, removing
               FROM mail.mailbox_security WHERE mailbox_id = $1"#,
            mailbox.id
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(row) = row else {
            return Ok(OwnWork::default());
        };
        let mut step = None;
        if let (Some(kind), Some(id), Some(password), true) = (
            row.step.as_deref(),
            row.step_id,
            row.password_hash,
            row.fresh,
        ) {
            let password = SecretString::from(password);
            let new_password = row.new_password;
            // A rule that came meanwhile wins: nobody removes it then.
            if kind == "removing" && !mailbox.two_step_asked {
                step = Some(Step {
                    id,
                    password,
                    new_password,
                    secret: None,
                });
            } else if kind == "confirmed" {
                let secret = self.unseal(mailbox.id, id, row.sealed_secret.as_deref());
                step = secret.map(|secret| Step {
                    id,
                    password,
                    new_password,
                    secret: Some(secret),
                });
            }
        }
        Ok(OwnWork {
            step,
            removing: row.removing,
            opens_a_place: row.opens,
            closes: row.closes.then_some(Place {
                known: row.known,
                made: row.made,
            }),
        })
    }

    /// Without the key the owner has to begin again. All other work on the mailbox goes on.
    fn unseal(&self, mailbox: Uuid, attempt: Uuid, sealed: Option<&[u8]>) -> Option<SecretString> {
        let sealer = self.sealer.as_ref()?;
        let opened = sealer.open(&sealed_for(mailbox, attempt), sealed?).ok();
        let text = opened.and_then(|bytes| String::from_utf8(bytes).ok());
        if text.is_none() {
            tracing::error!(mailbox_id = %mailbox,
                "cannot read what sets up two-step sign-in: is a key missing in MAILBOXES_ENCRYPTION_KEYS?");
        }
        text.map(SecretString::from)
    }

    /// Forgets what the mail server has. What came after the claim stays for the next visit.
    pub(crate) async fn own_work_done(
        &self,
        mailbox: &Claimed,
        done: &OwnWork,
        state: &AccountState,
    ) -> Result<(), StepError> {
        let known: Vec<String> = state.credentials.iter().map(|one| one.id.clone()).collect();
        let step = done.step.as_ref().map(|step| step.id);
        let mut tx = self.result_of(mailbox).await?;
        sqlx::query!(
            "UPDATE mail.mailbox_security s SET
                 step = CASE WHEN e.ends THEN NULL ELSE s.step END,
                 step_id = CASE WHEN e.ends THEN NULL ELSE s.step_id END,
                 sealed_secret = CASE WHEN e.ends THEN NULL ELSE s.sealed_secret END,
                 password_hash = CASE WHEN e.ends THEN NULL ELSE s.password_hash END,
                 new_password = s.new_password AND NOT e.ends,
                 step_until = CASE WHEN e.ends THEN NULL ELSE s.step_until END,
                 removing = ARRAY(SELECT unnest(s.removing) EXCEPT SELECT unnest($4::text[])),
                 place_open = $5,
                 known = CASE WHEN $5 THEN $6::text[]
                              WHEN $7 THEN '{}' ELSE s.known END,
                 place_until = CASE WHEN $7 THEN NULL ELSE s.place_until END,
                 made = CASE WHEN $7 THEN NULL ELSE s.made END
             FROM (SELECT mailbox_id, coalesce(step_id = $3 OR step_until <= now(), false) AS ends
                   FROM mail.mailbox_security WHERE mailbox_id = $1) e
             WHERE s.mailbox_id = e.mailbox_id
               AND EXISTS (SELECT 1 FROM mail.mailboxes m WHERE m.id = $1 AND m.leased_until = $2)",
            mailbox.id,
            mailbox.leased_until,
            step,
            &done.removing,
            done.opens_a_place,
            &known,
            done.closes.is_some()
        )
        .execute(tx.conn())
        .await?;
        // Together with the end of the attempt: there is no moment in which the page takes a
        // mailbox that has it for one that has not.
        sqlx::query!(
            "UPDATE mail.mailboxes SET two_step = $3 WHERE id = $1 AND leased_until = $2",
            mailbox.id,
            mailbox.leased_until,
            state.two_step
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

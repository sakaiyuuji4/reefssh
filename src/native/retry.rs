use super::*;

const DELAYS: [u64; 5] = [2, 4, 8, 16, 30];

#[derive(Default)]
pub(super) struct Retry {
    pub attempt: u8,
    pub at: Option<Instant>,
    pub ready_since: Option<Instant>,
}

impl App {
    fn can_retry(&self, id: u64) -> bool {
        let s = &self.sessions[&id];
        self.init["options"]["autoReconnect"] != false
            && !s.files.overlay_open()
            && !s.files.dirty()
            && !s.monitor.dirty()
            && !s.commands.dirty()
            && !self.plugins.dirty(id)
            && self.profiles.iter().any(|p| {
                p.id() == s.key
                    && p.auth_method == s.profile.auth_method
                    && p.key_path == s.profile.key_path
            })
            && match s.profile.auth_method {
                AuthMethod::Password => self.init["savedPasswords"]
                    .as_array()
                    .is_some_and(|saved| saved.iter().any(|key| key == &s.key)),
                AuthMethod::Agent | AuthMethod::PrivateKey => true,
                AuthMethod::Interactive => false,
            }
    }

    pub(super) fn schedule_retry(&mut self, id: u64) {
        if !self.can_retry(id) {
            return;
        }
        let retry = &mut self.sessions.get_mut(&id).unwrap().retry;
        // A flapping connection must not restart the backoff after every login.
        if retry
            .ready_since
            .take()
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(60))
        {
            retry.attempt = 0;
        }
        if let Some(&delay) = DELAYS.get(retry.attempt as usize) {
            retry.at = Some(Instant::now() + Duration::from_secs(delay));
        }
    }

    pub(super) fn retry_due(&mut self, now: Instant) {
        if self.prompt.is_some() || self.checking.is_some() {
            return;
        }
        let Some((&id, s)) = self
            .sessions
            .iter()
            .find(|(_, s)| s.retry.at.is_some_and(|at| at <= now))
        else {
            return;
        };
        // Re-check drafts, profiles and forgotten passwords after the delay.
        if !self.can_retry(id) {
            self.sessions.get_mut(&id).unwrap().retry.at = None;
            return;
        }
        self.open_session(
            s.profile.clone(),
            String::new(),
            true,
            false,
            Some(id),
            s.retry.attempt + 1,
        );
    }

    pub(super) fn cancel_retries(&mut self) {
        let mut connecting = vec![];
        for (&id, s) in &mut self.sessions {
            if s.phase == Phase::Connecting && s.retry.attempt > 0 {
                connecting.push(id);
            }
            s.retry = Retry::default();
        }
        for id in connecting {
            self.receive(json!({"type":"closed","id":id}));
        }
    }
}

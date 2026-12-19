//! Single-writer state for one live PTY. All times are monotonic milliseconds.
//! Caller holds the session lock until a permitted write is acknowledged.
const LEASE_MS: u64 = 30_000;

pub type Checked<T> = Result<T, &'static str>;

#[derive(Debug)]
pub struct Control {
    epoch: u64,
    holder: Option<String>,
    deadline: u64,
    offer: Option<String>,
    claimed_by: Option<String>,
    observed: Option<u64>,
}

impl Control {
    pub fn new(actor: &str, now: u64) -> Self {
        Self {
            epoch: 1,
            holder: Some(actor.to_owned()),
            deadline: now.saturating_add(LEASE_MS),
            offer: None,
            claimed_by: None,
            observed: None,
        }
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn holder(&self) -> Option<&str> {
        self.holder.as_deref()
    }
    pub fn recipient(&self) -> Option<&str> {
        self.offer.as_deref()
    }
    pub fn claimant(&self) -> Option<&str> {
        self.claimed_by.as_deref()
    }
    pub fn expire(&mut self, now: u64) -> bool {
        if self.holder.is_some() && now >= self.deadline {
            self.release();
            true
        } else {
            false
        }
    }
    pub fn release(&mut self) {
        self.epoch += 1;
        self.holder = None;
        self.offer = None;
        self.claimed_by = None;
        self.observed = None;
    }
    fn current(&self, epoch: u64) -> Checked<()> {
        if self.epoch == epoch {
            Ok(())
        } else {
            Err("STALE_CONTROL")
        }
    }
    pub fn check(&mut self, actor: &str, epoch: u64, now: u64) -> Checked<()> {
        self.expire(now);
        self.current(epoch)?;
        if self.holder() != Some(actor) {
            return Err("READ_ONLY");
        }
        self.deadline = now.saturating_add(LEASE_MS);
        Ok(())
    }
    /// Reserved for a human administrator by the instance policy.
    pub fn takeover(&mut self, actor: &str, epoch: u64, now: u64) -> Checked<()> {
        self.current(epoch)?;
        self.release();
        self.holder = Some(actor.to_owned());
        self.deadline = now.saturating_add(LEASE_MS);
        Ok(())
    }
    pub fn offer(&mut self, actor: &str, epoch: u64, to: &str, now: u64) -> Checked<()> {
        self.check(actor, epoch, now)?;
        if actor == to {
            return Err("SAME_OWNER");
        }
        self.release();
        self.offer = Some(to.to_owned());
        Ok(())
    }
    /// The caller checks whether the recipient matches this authenticated instance or group.
    pub fn claim(&mut self, actor: &str, epoch: u64) -> Checked<()> {
        self.current(epoch)?;
        if self.offer.is_none() {
            return Err("NO_OFFER");
        }
        if self.claimant().is_some_and(|id| id != actor) {
            return Err("ALREADY_CLAIMED");
        }
        self.claimed_by = Some(actor.to_owned());
        Ok(())
    }
    pub fn observe(&mut self, actor: &str, seq: u64) {
        if self.claimant() == Some(actor) {
            self.observed = Some(seq);
        }
    }
    pub fn accept(
        &mut self,
        actor: &str,
        epoch: u64,
        seq: u64,
        current_seq: u64,
        now: u64,
    ) -> Checked<()> {
        self.current(epoch)?;
        if self.claimant() != Some(actor) {
            return Err("NOT_CLAIMED");
        }
        if self.observed != Some(seq) || seq != current_seq {
            return Err("SNAPSHOT_REQUIRED");
        }
        self.takeover(actor, epoch, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_requires_claim_and_recent_observation() {
        let mut c = Control::new("muse", 0);
        c.takeover("owner", 1, 100).unwrap();
        assert_eq!(c.check("muse", 1, 101), Err("STALE_CONTROL"));
        assert_eq!(c.check("muse", 2, 101), Err("READ_ONLY"));
        c.offer("owner", 2, "codex", 130).unwrap();
        assert_eq!(c.holder(), None);
        c.observe("one", 90);
        c.claim("one", 3).unwrap();
        assert_eq!(c.claim("two", 3), Err("ALREADY_CLAIMED"));
        assert_eq!(c.check("one", 3, 140), Err("READ_ONLY"));
        assert_eq!(c.accept("one", 3, 90, 90, 140), Err("SNAPSHOT_REQUIRED"));
        c.observe("one", 90);
        assert_eq!(c.accept("one", 3, 90, 91, 141), Err("SNAPSHOT_REQUIRED"));
        c.observe("one", 91);
        c.accept("one", 3, 91, 91, 142).unwrap();
        assert_eq!(c.holder(), Some("one"));
        assert!(c.check("one", 4, 143).is_ok());
        assert_eq!(c.check("owner", 2, 144), Err("STALE_CONTROL"));
    }
    #[test]
    fn stale_connections_cannot_regain_control() {
        let mut c = Control::new("muse", 0);
        c.check("muse", 1, 29_999).unwrap();
        assert!(!c.expire(59_998));
        assert!(c.expire(59_999));
        assert!(c.holder().is_none());
        c.takeover("owner", 2, 61_000).unwrap();
        assert!(c.check("muse", 1, 62_000).is_err());
        assert_eq!(c.holder(), Some("owner"));
    }
    #[test]
    fn human_override_cancels_pending_offer() {
        let mut c = Control::new("owner", 0);
        c.offer("owner", 1, "codex", 100).unwrap();
        c.claim("codex-1", 2).unwrap();
        c.observe("codex-1", 8);
        c.takeover("owner", 2, 101).unwrap();
        assert_eq!(c.accept("codex-1", 2, 8, 8, 102), Err("STALE_CONTROL"));
    }
}

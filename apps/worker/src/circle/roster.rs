//! Every device replays signed membership decisions from the same founder.
//! A conflicting history cannot silently replace decisions already applied.
use super::*;
use crate::engine::verify_proof;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Card {
    pub id: String,
    pub key: String,
    pub cert: String,
    pub name: String,
    pub system: String,
    pub addresses: Vec<String>,
    pub serial: u64,
    pub relay: bool,
    pub proof: String,
}

impl Card {
    fn message(&self) -> Result<String> {
        Ok(serde_json::to_string(&(
            "nyoru/card/1",
            &self.key,
            &self.cert,
            &self.name,
            &self.system,
            &self.addresses,
            self.serial,
            self.relay,
        ))?)
    }

    pub fn sign(&mut self, device: &Device) -> Result<()> {
        self.proof = device.sign(&self.message()?);
        Ok(())
    }

    pub fn verify(&self) -> Result<()> {
        check_name(&self.name)?;
        check_addresses(&self.addresses)?;
        ensure!(
            self.system.len() <= 80
                && !self.system.contains(char::is_control)
                && self.key.len() <= 64
                && self.cert.len() <= 5500
                && verify_proof(&self.id, &self.key, &self.proof, &self.message()?),
            "FORBIDDEN"
        );
        Ok(())
    }

    pub fn summary(&self) -> Value {
        json!({"id":self.id, "name":self.name, "system":self.system,
               "addresses":self.addresses, "relay":self.relay})
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Decision {
    Create {
        founder: Card,
        circle: String,
    },
    Admit {
        member: Card,
        admin: bool,
        invitation: String,
    },
    Role {
        id: String,
        admin: bool,
    },
    Remove {
        id: String,
        clear: bool,
    },
    Recovery {
        devices: BTreeSet<String>,
        required: usize,
    },
    Restore {
        id: String,
        approvals: BTreeMap<String, String>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    previous: String,
    pub author: String,
    pub decision: Decision,
    pub signature: String,
}

impl Entry {
    fn message(&self) -> Result<String> {
        Ok(serde_json::to_string(&(
            "nyoru/member/1",
            &self.previous,
            &self.author,
            &self.decision,
        ))?)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Roster {
    pub id: String,
    pub log: Vec<Entry>,
    pub members: BTreeMap<String, Card>,
    pub admins: BTreeSet<String>,
    pub removed: BTreeMap<String, Card>,
    pub recovery: BTreeSet<String>,
    pub required: usize,
}

impl Roster {
    pub fn head(&self) -> String {
        self.log
            .last()
            .map(|e| e.signature.clone())
            .unwrap_or_default()
    }

    pub fn recovery_message(&self, target: &str) -> String {
        format!("nyoru/recover/1|{}|{}|{target}", self.id, self.head())
    }

    pub fn append(&mut self, device: &Device, decision: Decision) -> Result<()> {
        let mut entry = Entry {
            previous: self.head(),
            author: device.id.clone(),
            decision,
            signature: String::new(),
        };
        entry.signature = device.sign(&entry.message()?);
        self.apply(entry)
    }

    pub fn extend(&mut self, entries: &[Entry]) -> Result<()> {
        for entry in entries {
            self.apply(entry.clone())?;
        }
        Ok(())
    }

    fn apply(&mut self, entry: Entry) -> Result<()> {
        ensure!(entry.previous == self.head(), "CIRCLE_CONFLICT");
        let author = match &entry.decision {
            Decision::Create { founder, .. } => {
                ensure!(
                    self.log.is_empty() && entry.author == founder.id,
                    "FORBIDDEN"
                );
                founder.verify()?;
                founder
            }
            decision => {
                let is_exit =
                    matches!(decision, Decision::Remove { id, clear:false } if id == &entry.author);
                ensure!(
                    is_exit
                        || self.admins.contains(&entry.author)
                        || matches!(decision, Decision::Restore { .. }),
                    "FORBIDDEN"
                );
                self.members.get(&entry.author).context("FORBIDDEN")?
            }
        };
        ensure!(
            verify_proof(&author.id, &author.key, &entry.signature, &entry.message()?),
            "FORBIDDEN"
        );
        match &entry.decision {
            Decision::Create { founder, circle } => {
                ensure!(Uuid::parse_str(circle).is_ok(), "INVALID_ARGUMENT");
                self.id = circle.clone();
                self.admins.insert(founder.id.clone());
                self.members.insert(founder.id.clone(), founder.clone());
            }
            Decision::Admit {
                member,
                admin,
                invitation,
            } => {
                member.verify()?;
                ensure!(
                    !self.members.contains_key(&member.id)
                        && self
                            .members
                            .values()
                            .chain(self.removed.values())
                            .all(|device| device.cert != member.cert || device.id == member.id)
                        && !invitation.is_empty()
                        && !self.log.iter().any(|event| matches!(&event.decision,
                    Decision::Admit { invitation: used, .. } if used == invitation)),
                    "CIRCLE_USED"
                );
                self.removed.remove(&member.id);
                self.members.insert(member.id.clone(), member.clone());
                if *admin {
                    self.admins.insert(member.id.clone());
                }
            }
            Decision::Role { id, admin } => {
                ensure!(self.members.contains_key(id), "NOT_FOUND");
                if *admin {
                    self.admins.insert(id.clone());
                } else {
                    self.demote(id)?;
                }
            }
            Decision::Remove { id, .. } => {
                self.demote(id)?;
                let old = self.members.remove(id).context("NOT_FOUND")?;
                self.removed.insert(id.clone(), old);
                self.recovery.remove(id);
            }
            Decision::Recovery { devices, required } => {
                ensure!(
                    (2..=devices.len()).contains(required)
                        && devices.len() <= 8
                        && devices.iter().all(|id| self.members.contains_key(id)),
                    "INVALID_ARGUMENT"
                );
                self.recovery = devices.clone();
                self.required = *required;
            }
            Decision::Restore { id, approvals } => {
                ensure!(
                    self.members.contains_key(id)
                        && self.required >= 2
                        && approvals.len() >= self.required,
                    "RECOVERY_QUORUM"
                );
                for (signer, signature) in approvals {
                    let card = self.members.get(signer).context("FORBIDDEN")?;
                    ensure!(
                        self.recovery.contains(signer)
                            && verify_proof(
                                signer,
                                &card.key,
                                signature,
                                &self.recovery_message(id)
                            ),
                        "FORBIDDEN"
                    );
                }
                self.admins.insert(id.clone());
            }
        }
        self.log.push(entry);
        Ok(())
    }

    fn demote(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.admins.len() > 1 || !self.admins.contains(id),
            "LAST_ADMIN"
        );
        self.admins.remove(id);
        Ok(())
    }

    pub fn removal(&self, id: &str) -> Option<&str> {
        self.log
            .iter()
            .rev()
            .find_map(|entry| match &entry.decision {
                Decision::Remove {
                    id: target,
                    clear: true,
                } if target == id => Some(entry.signature.as_str()),
                _ => None,
            })
    }

    pub fn update_card(&mut self, card: &Card) -> Result<bool> {
        let Some(current) = self.members.get_mut(&card.id) else {
            return Ok(false);
        };
        if current.serial >= card.serial {
            return Ok(false);
        }
        card.verify()?;
        ensure!(current.cert == card.cert, "FORBIDDEN");
        *current = card.clone();
        Ok(true)
    }
}

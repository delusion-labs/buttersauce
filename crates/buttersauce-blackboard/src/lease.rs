//! Exclusive resource leases with TTL expiry.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use buttersauce_events::{ButtersauceEvent, LeaseAction};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct LeaseRecord {
    pub lease_id: String,
    pub resource: String,
    pub holder: String,
    pub expires_at: Instant,
    pub expires_at_ms: u64,
}

#[derive(Debug, Default)]
pub struct LeaseTable {
    by_resource: HashMap<String, LeaseRecord>,
    by_id: HashMap<String, String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl LeaseTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn purge_expired(&mut self) -> Vec<ButtersauceEvent> {
        let now = Instant::now();
        let expired: Vec<_> = self
            .by_resource
            .iter()
            .filter(|(_, r)| r.expires_at <= now)
            .map(|(k, r)| (k.clone(), r.clone()))
            .collect();
        let mut events = Vec::new();
        for (resource, rec) in expired {
            self.by_id.remove(&rec.lease_id);
            self.by_resource.remove(&resource);
            events.push(ButtersauceEvent::lease(
                rec.resource,
                rec.holder,
                rec.lease_id,
                LeaseAction::Expired,
                None,
            ));
        }
        events
    }

    pub fn acquire(
        &mut self,
        resource: impl Into<String>,
        holder: impl Into<String>,
        ttl_ms: u64,
    ) -> Result<(LeaseRecord, ButtersauceEvent), Box<ButtersauceEvent>> {
        self.purge_expired();
        let resource = resource.into();
        let holder = holder.into();
        if let Some(existing) = self.by_resource.get(&resource).cloned() {
            if existing.holder != holder {
                let denied = ButtersauceEvent::lease(
                    resource.clone(),
                    holder,
                    existing.lease_id.clone(),
                    LeaseAction::Denied,
                    Some(ttl_ms),
                );
                return Err(Box::new(denied));
            }
            // Same holder → renew in place
            return self.renew(&existing.lease_id, ttl_ms).map_err(|_| {
                Box::new(ButtersauceEvent::lease(
                    resource,
                    holder,
                    "",
                    LeaseAction::Denied,
                    Some(ttl_ms),
                ))
            });
        }
        let lease_id = Uuid::new_v4().to_string();
        let expires_at = Instant::now() + Duration::from_millis(ttl_ms);
        let rec = LeaseRecord {
            lease_id: lease_id.clone(),
            resource: resource.clone(),
            holder: holder.clone(),
            expires_at,
            expires_at_ms: now_ms() + ttl_ms,
        };
        self.by_id.insert(lease_id.clone(), resource.clone());
        self.by_resource.insert(resource.clone(), rec.clone());
        let ev = ButtersauceEvent::lease(
            resource,
            holder,
            lease_id,
            LeaseAction::Acquired,
            Some(ttl_ms),
        );
        Ok((rec, ev))
    }

    pub fn renew(
        &mut self,
        lease_id: &str,
        ttl_ms: u64,
    ) -> Result<(LeaseRecord, ButtersauceEvent), String> {
        self.purge_expired();
        let resource = self
            .by_id
            .get(lease_id)
            .cloned()
            .ok_or_else(|| format!("unknown lease {lease_id}"))?;
        let rec = self
            .by_resource
            .get_mut(&resource)
            .ok_or_else(|| format!("missing resource for {lease_id}"))?;
        if rec.lease_id != lease_id {
            return Err("lease id mismatch".into());
        }
        rec.expires_at = Instant::now() + Duration::from_millis(ttl_ms);
        rec.expires_at_ms = now_ms() + ttl_ms;
        let out = rec.clone();
        let ev = ButtersauceEvent::lease(
            out.resource.clone(),
            out.holder.clone(),
            out.lease_id.clone(),
            LeaseAction::Renewed,
            Some(ttl_ms),
        );
        Ok((out, ev))
    }

    pub fn release(&mut self, lease_id: &str) -> Result<(LeaseRecord, ButtersauceEvent), String> {
        let resource = self
            .by_id
            .remove(lease_id)
            .ok_or_else(|| format!("unknown lease {lease_id}"))?;
        let rec = self
            .by_resource
            .remove(&resource)
            .ok_or_else(|| format!("missing resource for {lease_id}"))?;
        let ev = ButtersauceEvent::lease(
            rec.resource.clone(),
            rec.holder.clone(),
            rec.lease_id.clone(),
            LeaseAction::Released,
            None,
        );
        Ok((rec, ev))
    }

    pub fn len(&self) -> usize {
        self.by_resource.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_resource.is_empty()
    }

    pub fn snapshot(&self) -> Vec<LeaseRecord> {
        self.by_resource.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_lease() {
        let mut t = LeaseTable::new();
        let (a, _) = t.acquire("mic", "audio", 5_000).unwrap();
        assert!(t.acquire("mic", "other", 5_000).is_err());
        let (_b, _) = t.release(&a.lease_id).unwrap();
        assert!(t.acquire("mic", "other", 5_000).is_ok());
    }
}

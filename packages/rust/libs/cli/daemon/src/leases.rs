//! The weighted lease ledger: what the daemon has granted, in job units.
//!
//! Build leases hold a fixed number of job slots and eval leases a weight by
//! eval kind. The ledger counts only what the daemon granted, never figures a
//! client reports, and every grant must fit all three machine caps.

use crate::config::DaemonConfig;
use crate::protocol::{EvalKind, LeaseRequest};

/// What one admitted lease holds against the caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    Eval { units: u32 },
    Build { slots: u32 },
}

impl Grant {
    /// The job slots a build grant carries to the client.
    pub fn slots(&self) -> Option<u32> {
        match self {
            Self::Eval { .. } => None,
            Self::Build { slots } => Some(*slots),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub max_build_jobs: u32,
    pub max_eval_units: u32,
    pub max_total: usize,
    pub planner_eval_weight: u32,
}

impl Caps {
    pub fn from_config(config: &DaemonConfig) -> Self {
        Self {
            max_build_jobs: config.max_build_jobs,
            max_eval_units: config.max_eval_units,
            max_total: config.max_total,
            planner_eval_weight: config.planner_eval_weight,
        }
    }

    /// The streaming planner eval is the heavy kind; every other eval weighs one.
    pub fn eval_weight(&self, eval: EvalKind) -> u32 {
        match eval {
            EvalKind::Planner => self.planner_eval_weight,
            EvalKind::Catalog | EvalKind::Profiling | EvalKind::Cutoff => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    caps: Caps,
    build_jobs: u32,
    eval_units: u32,
    leases: usize,
}

impl Ledger {
    pub fn new(caps: Caps) -> Self {
        Self {
            caps,
            build_jobs: 0,
            eval_units: 0,
            leases: 0,
        }
    }

    /// The grant `request` would receive now, or `None` when it does not fit.
    /// A build is granted the free slots up to what it asked for.
    pub fn offer(&self, request: &LeaseRequest) -> Option<Grant> {
        if self.leases >= self.caps.max_total {
            return None;
        }
        match request {
            LeaseRequest::Eval { eval } => {
                let units = self.caps.eval_weight(*eval);
                (self.eval_units + units <= self.caps.max_eval_units)
                    .then_some(Grant::Eval { units })
            }
            LeaseRequest::Build { slots } => {
                let free = self.caps.max_build_jobs - self.build_jobs;
                (free > 0).then(|| Grant::Build {
                    slots: (*slots).min(free),
                })
            }
        }
    }

    pub fn take(&mut self, grant: Grant) {
        self.leases += 1;
        match grant {
            Grant::Eval { units } => self.eval_units += units,
            Grant::Build { slots } => self.build_jobs += slots,
        }
    }

    pub fn give_back(&mut self, grant: Grant) {
        self.leases -= 1;
        match grant {
            Grant::Eval { units } => self.eval_units -= units,
            Grant::Build { slots } => self.build_jobs -= slots,
        }
    }

    pub fn build_jobs(&self) -> u32 {
        self.build_jobs
    }

    pub fn eval_units(&self) -> u32 {
        self.eval_units
    }

    pub fn leases(&self) -> usize {
        self.leases
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.caps);
    }
}

#[cfg(test)]
mod tests;

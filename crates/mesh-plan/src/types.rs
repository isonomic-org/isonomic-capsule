// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the planner reads: one call's request, and each host as the
//! origin sees it. Every field comes from a capacity record, a pin, the
//! origin's own settings or a measurement; none holds content.

/// One call that needs a model instance.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The model's one id everywhere (the catalogue id).
    pub model: String,
    /// The file format the model is in; a host must have a runtime that
    /// reads it.
    pub format: String,
    /// The model file's size.
    pub size_bytes: u64,
    /// The memory an instance needs while it runs. The caller computes it
    /// (an estimator, or the engine's present rule); the planner only
    /// compares it with each host's budget.
    pub need_bytes: u64,
    /// Dictation, completion while typing: the origin itself is preferred.
    pub latency_critical: bool,
    /// The host whose instance served this session's last turn, if any. It
    /// keeps the session while it is a candidate and still has the model
    /// loaded, so its context cache is reused.
    pub session_host: Option<String>,
}

/// A host's power source. `Unknown` is treated as battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Mains,
    Battery,
    Unknown,
}

/// A host's heat level. `Unknown` is treated as nominal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
    Unknown,
}

impl Thermal {
    /// The level the planner acts on.
    pub fn effective(self) -> Thermal {
        match self {
            Thermal::Unknown => Thermal::Nominal,
            level => level,
        }
    }
}

/// Whether a host takes new work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Ready,
    /// About to sleep, shut down or stop serving.
    Leaving,
    /// No connection, or nothing heard for too long.
    Unreachable,
}

/// The memory a host's models run in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Memory {
    /// Separate accelerator memory: what is free on it now. Residents are
    /// already counted out.
    Accelerator { free_bytes: u64 },
    /// Memory the accelerator shares with the system.
    Unified {
        total_bytes: u64,
        /// The working-set limit the system recommends for the
        /// accelerator.
        working_set_bytes: u64,
    },
    /// No accelerator: models run on the processor.
    Processor {
        free_bytes: u64,
        /// The largest model the hardware profile allows; `None` is no
        /// ceiling.
        max_model_bytes: Option<u64>,
    },
}

/// A model instance resident on a host.
#[derive(Debug, Clone, PartialEq)]
pub struct Resident {
    pub model: String,
    /// The memory it holds.
    pub bytes: u64,
    /// Pinned `loaded` there: never unloaded to make room.
    pub pinned: bool,
    /// A call is in flight on it, or waiting for it to load: never
    /// unloaded.
    pub busy: bool,
    /// Loaded less than the minimum time ago: never unloaded, so two
    /// origins cannot evict each other's loads in turn.
    pub fresh: bool,
    /// Seconds since it last served a call; the longest idle goes first.
    pub idle_secs: u64,
    /// It can take one more call now.
    pub free_slot: bool,
}

/// Where a pinned model lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// This model lives on this host.
    Here,
    /// This model is never loaded on this host.
    NotHere,
}

/// Whether a pinned model stays loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    Loaded,
    OnDemand,
}

/// What a `Here` pin means while its host cannot serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Else {
    /// Answer that the model is unavailable.
    Fail,
    /// Let the planner place it elsewhere.
    Auto,
}

/// A pin, recorded at the host it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin {
    pub place: Where,
    pub keep: Keep,
    pub otherwise: Else,
}

/// A measured rate for one model on one host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    /// Tokens per second while answering.
    pub decode_per_sec: f64,
    /// Seconds a load took.
    pub load_secs: f64,
}

/// The measured link from the origin to a host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    /// Median round trip over the last minute, in milliseconds.
    pub rtt_ms: f64,
    /// Usable rate in bytes per second, from the last transfer or the
    /// first probe.
    pub bytes_per_sec: f64,
}

/// One host, as the origin sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    /// The host's device key fingerprint.
    pub id: String,
    /// This host is the origin itself.
    pub origin: bool,
    pub availability: Availability,
    /// The host gives the origin the role this work needs. The origin
    /// always has it on itself.
    pub role: bool,
    /// The origin's person allowed this host for model calls. The origin
    /// itself is always allowed.
    pub allowed: bool,
    /// File formats its runtimes read.
    pub formats: Vec<String>,
    pub power: Power,
    /// Its person lets it serve other devices on battery.
    pub serve_on_battery: bool,
    pub thermal: Thermal,
    pub memory: Memory,
    /// What its person's own programs keep; see [`crate::default_reserve`].
    pub reserve_bytes: u64,
    pub residents: Vec<Resident>,
    /// Pins at this host, by model.
    pub pins: Vec<(String, Pin)>,
    /// Measured rates, by model.
    pub rates: Vec<(String, Rate)>,
    /// Models whose weights this host already holds.
    pub weights: Vec<String>,
    /// The link from the origin; `None` for the origin itself.
    pub link: Option<Link>,
}

impl Host {
    /// The pin this host holds for `model`, if any.
    pub fn pin(&self, model: &str) -> Option<Pin> {
        self.pins.iter().find(|(m, _)| m == model).map(|(_, p)| *p)
    }

    /// The measured rate of `model` here, if any.
    pub fn rate(&self, model: &str) -> Option<Rate> {
        self.rates.iter().find(|(m, _)| m == model).map(|(_, r)| *r)
    }

    /// The resident instance of `model` here, if one is loaded.
    pub fn resident(&self, model: &str) -> Option<&Resident> {
        self.residents.iter().find(|r| r.model == model)
    }

    /// Whether this host already holds `model`'s weights.
    pub fn has_weights(&self, model: &str) -> bool {
        self.weights.iter().any(|m| m == model) || self.resident(model).is_some()
    }
}

/// Why a host is not in a plan. The names are the host's refusal reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Not connected, or nothing heard for too long.
    Unreachable,
    /// About to sleep, shut down or stop serving.
    Leaving,
    /// It does not give the origin the role the work needs.
    NoRole,
    /// The origin's person has not allowed it for model calls.
    NotAllowed,
    /// None of its runtimes reads the model's format.
    NoRuntime,
    /// On battery (or power unknown), and it is not the origin and does
    /// not serve on battery.
    OnBattery,
    /// Its heat is `serious` or worse.
    Thermal,
    /// A pin keeps the model off it.
    PinnedAway,
    /// The instance does not fit, even after unloading what it may.
    NoFit,
    /// A pin places the model on another host and says to fail when that
    /// host cannot serve.
    PinnedElsewhere,
}

impl Reason {
    /// The reason as the wire names it.
    pub fn name(self) -> &'static str {
        match self {
            Reason::Unreachable => "unreachable",
            Reason::Leaving => "leaving",
            Reason::NoRole => "no_role",
            Reason::NotAllowed => "not_allowed",
            Reason::NoRuntime => "no_runtime",
            Reason::OnBattery => "on_battery",
            Reason::Thermal => "thermal",
            Reason::PinnedAway => "pinned_away",
            Reason::NoFit => "no_fit",
            Reason::PinnedElsewhere => "pinned_elsewhere",
        }
    }
}

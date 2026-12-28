//! UTC-aligned bars are formed only from complete, contiguous prefixes.
//! A stream that starts mid-period waits for the next boundary.
use super::{Dataset, references::ReferenceClock};
use crate::{
    domain::Bar,
    strategy::{Clock, Frames, Library, Plan, State, Tracker, Var},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Stream {
    period: i64,
    pending: Option<Bar>,
    tracker: Tracker,
}

impl Stream {
    fn new(period: u32, lib: &Library) -> Self {
        Self {
            period: i64::from(period),
            pending: None,
            tracker: lib.tracker(),
        }
    }

    fn push(
        &mut self,
        lib: &Library,
        input: Bar,
        interest: &[super::OpenInterest],
        step: u32,
        preview: bool,
    ) -> Option<&[Option<f64>]> {
        if (input.ts - i64::from(step)) % self.period == 0 {
            self.pending = Some(input);
        } else if let Some(prefix) = &mut self.pending {
            prefix.extend(input);
        }
        let close = step > 0 && input.ts % self.period == 0;
        let bar = if close {
            self.pending.take()
        } else {
            self.pending
        }?;
        if !close && !preview {
            return None;
        }
        Some(self.tracker.sample_with_interest(lib, bar, interest, close))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Market {
    step: u32,
    main: Stream,
    clean: Option<Stream>,
    higher: Vec<Stream>,
    linked: Vec<ReferenceClock>,
    current: Vec<Option<f64>>,
    prev: Vec<Option<f64>>,
    pub boundary: bool,
    pub valid_sample: bool,
    #[serde(skip)]
    pub wick_now: bool,
    #[serde(skip)]
    pub(crate) partial: bool,
    pub flagged: bool,
}

impl Market {
    pub fn new(plan: &Plan, step: u32) -> Self {
        let p = plan.strategy.period_secs;
        let make = |n| Stream::new(n, &plan.library);
        Self {
            step,
            main: make(p),
            clean: plan.wick.as_ref().map(|_| make(p)),
            higher: plan.periods.iter().map(|&p| make(p)).collect(),
            linked: plan
                .strategy
                .references
                .iter()
                .map(|_| ReferenceClock::new(&plan.library))
                .collect(),
            current: vec![None; plan.library.len()],
            prev: vec![None; plan.library.len()],
            boundary: false,
            valid_sample: false,
            wick_now: false,
            partial: false,
            flagged: false,
        }
    }

    pub(crate) fn prime(&mut self, plan: &Plan, data: &Dataset) {
        let step = self.step;
        self.step = 300;
        for &b in &data.warmup_5m {
            self.push(plan, data, b, &mut State::default());
        }
        self.step = step;
    }
    // The upstream snapshot already contains the whole open sample. Always
    // project from the last committed frames to avoid summing its volume twice.
    pub(crate) fn set_interval(&mut self, step: u32) {
        self.step = step;
    }
    pub(crate) fn forming(&self, elapsed: u32) -> Self {
        let mut preview = self.clone();
        preview.step = elapsed;
        preview.partial = true;
        preview
    }

    pub fn ready(&self, plan: &Plan) -> bool {
        self.valid_sample && self.warmed(plan)
    }

    pub fn warmed(&self, plan: &Plan) -> bool {
        !self.flagged
            && self.links_ready()
            && self.main.tracker.count >= plan.strategy.warmup
            && self.clean.as_ref().unwrap_or(&self.main).tracker.count >= plan.strategy.clean_warmup
    }

    pub fn links_ready(&self) -> bool {
        self.linked.iter().all(|r| r.ready)
    }

    pub fn push(&mut self, plan: &Plan, data: &Dataset, input: Bar, state: &mut State) {
        for (clock, cfg) in self.linked.iter_mut().zip(&plan.strategy.references) {
            clock.advance(
                &plan.library,
                cfg,
                &data.references[&cfg.id],
                input.visible(),
            );
        }
        if (input.ts - i64::from(self.step)) % self.main.period == 0 {
            self.flagged = false;
        }
        self.prev.copy_from_slice(self.main.tracker.confirmed());
        let mut clean = input;
        self.wick_now = false;
        if let Some(wick) = &plan.wick {
            let mark = input.mark();
            state.set(
                Var::Deviation,
                100. * (1. - input.low / mark).max(input.high / mark - 1.),
            );
            if wick.eval(self, state).is_some_and(|n| n != 0.) {
                self.flagged = true;
                self.wick_now = true;
                clean.low = input.open.min(input.close);
                clean.high = input.open.max(input.close);
            }
        }
        self.boundary = !self.partial && input.ts % self.main.period == 0;
        let sample = self.main.push(
            &plan.library,
            input,
            &data.open_interest,
            self.step,
            plan.strategy.timing == crate::strategy::Timing::Intrabar,
        );
        self.valid_sample = sample.is_some();
        if let Some(values) = sample {
            self.current.copy_from_slice(values);
        } else {
            self.current.copy_from_slice(&self.prev);
        }
        if let Some(s) = &mut self.clean {
            s.push(&plan.library, clean, &data.open_interest, self.step, false);
        }
        for stream in &mut self.higher {
            stream.push(
                &plan.library,
                clean,
                &data.open_interest,
                self.step,
                plan.scores.is_some() && plan.strategy.timing == crate::strategy::Timing::Intrabar,
            );
        }
    }
}

impl Frames for Market {
    fn value(&self, clock: Clock, slot: usize) -> Option<f64> {
        match clock {
            Clock::Current => self.current[slot],
            Clock::Previous => self.prev[slot],
            Clock::Clean => self
                .clean
                .as_ref()
                .unwrap_or(&self.main)
                .tracker
                .confirmed()[slot],
            Clock::Sample(i) => {
                let stream = &self.higher[i];
                if stream.pending.is_some() {
                    stream.tracker.preview()[slot]
                } else {
                    stream.tracker.confirmed()[slot]
                }
            }
            Clock::Higher(i) => self.higher[i].tracker.confirmed()[slot],
            Clock::Reference(i) => self.linked[i].value(slot),
        }
    }
}

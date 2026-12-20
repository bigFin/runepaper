//! One replaceable demand slot, shared by Settings and the managed-pipe owner.
use std::sync::{Arc, Mutex};

pub const LABELS: [&str; 4] = ["Bass", "Mid", "Treble", "Kick"];

pub fn draw(bars: &[rune::Pixels; 4], levels: [u8; 4]) {
    for ((bar, level), color) in bars.iter().zip(levels).zip([
        [59, 196, 163, 255],
        [66, 163, 237, 255],
        [169, 132, 245, 255],
        [247, 152, 77, 255],
    ]) {
        let mut strip = [[76, 85, 101, 255]; 56];
        strip[..(usize::from(level) * 56 + 127) / 255].fill(color);
        bar.set(56, 6, strip.as_flattened().repeat(6));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    renderer: u64,
    visibility: u64,
}

#[derive(Default)]
struct State {
    renderer: Option<u64>,
    visibility: u64,
    levels: [u8; 4],
}

struct Shared {
    state: Mutex<State>,
    bars: [rune::Pixels; 4],
}

#[derive(Clone)]
pub struct Demand(Arc<Shared>);

impl Default for Demand {
    fn default() -> Self {
        let bars = Default::default();
        draw(&bars, [0; 4]);
        Self(Arc::new(Shared {
            state: Default::default(),
            bars,
        }))
    }
}

impl Demand {
    pub fn bars(&self) -> &[rune::Pixels; 4] {
        &self.0.bars
    }

    fn change(&self, state: &mut State, renderer: Option<u64>) {
        if state.renderer != renderer {
            state.renderer = renderer;
            state.visibility += 1;
            self.paint(state, [0; 4]);
        }
    }

    pub fn set(&self, renderer: Option<u64>) {
        self.change(&mut self.0.state.lock().unwrap(), renderer);
    }

    pub fn retire(&self, renderer: u64) {
        let mut state = self.0.state.lock().unwrap();
        if state.renderer == Some(renderer) {
            self.change(&mut state, None);
        }
    }

    pub fn ticket(&self, renderer: u64) -> Option<Ticket> {
        let state = self.0.state.lock().unwrap();
        (state.renderer == Some(renderer)).then_some(Ticket {
            renderer,
            visibility: state.visibility,
        })
    }

    pub fn publish(&self, ticket: Ticket, levels: [u8; 4]) -> bool {
        let mut state = self.0.state.lock().unwrap();
        if state.renderer != Some(ticket.renderer) || state.visibility != ticket.visibility {
            return false;
        }
        // Pixels wakes the scene from this worker thread without scheduling a
        // Settings state update or accessibility announcement. Keep the lock
        // through publication so revocation also clears an already drawn frame.
        self.paint(&mut state, levels);
        true
    }

    fn paint(&self, state: &mut State, levels: [u8; 4]) {
        if state.levels != levels {
            state.levels = levels;
            draw(&self.0.bars, levels);
        }
    }
}

//! Animal behaviour — the wander brain shared by every passive mob.
//!
//! The first animal is a pig, but the brain only knows about "meander around
//! the terrain": alternate between grazing pauses and slow walks, turn
//! around when a cliff or water edge is detected, and hop over a one-block
//! obstacle when the physics tick reports a horizontal collision.
//!
//! The brain is deliberately free of world access. [`super::Entity::tick`]
//! asks its [`BlockView`](crate::core::game::player::BlockView) about blocks
//! ahead and passes the results in, which keeps the decision logic testable
//! with a fake view and keeps the entity/renderer dependency arrow clean.

use std::f64::consts::TAU;

use super::rng::Rng;

/// Current high-level activity of a passive animal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnimalState {
    /// Standing still / grazing. The animal re-evaluates when its timer
    /// runs out.
    Idle,
    /// Walking in a straight line at `heading` until the timer runs out or
    /// the physics tick reports an obstacle.
    Walking,
}

/// What the brain wants the body to do this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnimalIntent {
    /// Desired world heading in radians (`Euler::direction` convention:
    /// heading 0 faces `-Z`). `None` while grazing.
    pub heading: Option<f64>,
    /// A one-block hop is requested (blocked while grounded on dry land).
    pub jump: bool,
}

/// Wander/grazing state machine for a pig.
#[derive(Clone, Debug)]
pub struct AnimalBrain {
    rng: Rng,
    state: AnimalState,
    timer: f32,
    heading: f64,
    jump_cooldown: f32,
}

impl AnimalBrain {
    /// Seedable so spawned animals (and unit tests) get reproducible
    /// decisions. Each entity is seeded from the manager's PRNG stream.
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        // Start with a short graze so a freshly spawned herd doesn't all
        // bolt in the same direction on the first tick.
        let timer = rng.range_f64(0.5, 2.0) as f32;
        let heading = rng.range_f64(0.0, TAU);
        Self {
            rng,
            state: AnimalState::Idle,
            timer,
            heading,
            jump_cooldown: 0.0,
        }
    }

    /// Current activity, exposed for tests and future HUD/behaviour work.
    pub fn state(&self) -> AnimalState {
        self.state
    }

    /// Walk heading while [`AnimalState::Walking`]; arbitrary (last used)
    /// when idle.
    pub fn heading(&self) -> f64 {
        self.heading
    }

    /// Advance timers and return this tick's intent.
    ///
    /// `grounded`, `in_water`, and `blocked` are the *previous* physics
    /// tick's results — one tick of AI latency is invisible at 30 Hz and
    /// keeps the brain independent from the collision query.
    pub fn think(
        &mut self,
        dt: f32,
        grounded: bool,
        in_water: bool,
        blocked: bool,
    ) -> AnimalIntent {
        self.timer -= dt;
        self.jump_cooldown = (self.jump_cooldown - dt).max(0.0);

        let mut jump = false;
        if blocked
            && grounded
            && !in_water
            && self.state == AnimalState::Walking
            && self.jump_cooldown == 0.0
        {
            jump = true;
            self.jump_cooldown = 1.0;
            // A pig that keeps walking into the same wall shouldn't grind
            // there forever: sometimes give up and graze / pick a new line.
            if self.rng.next_f32() < 0.35 {
                self.start_idle();
            }
        }

        if self.timer <= 0.0 {
            match self.state {
                AnimalState::Idle => self.start_walking(),
                AnimalState::Walking => self.start_idle(),
            }
        }

        AnimalIntent {
            heading: (self.state == AnimalState::Walking).then_some(self.heading),
            jump,
        }
    }

    /// Steer away from a cliff / water edge detected by the body. Called by
    /// [`super::Entity`] on its throttled edge scan; the new heading points
    /// roughly back where the animal came from plus a random fan-out so a
    /// herd doesn't all reverse on the same line.
    pub fn turn_around(&mut self) {
        self.heading += std::f64::consts::PI + self.rng.range_f64(-0.6, 0.6);
        if self.state == AnimalState::Idle {
            // Resume walking without re-rolling the heading we just chose:
            // `start_walking` would pick a fresh random direction and undo
            // the U-turn.
            self.state = AnimalState::Walking;
            self.timer = self.rng.range_f64(1.5, 3.5) as f32;
        }
    }

    /// Test hook: force a known walk heading so movement/physics tests
    /// don't depend on the randomised idle timer.
    #[cfg(test)]
    pub(crate) fn force_walk(&mut self, heading: f64, seconds: f32) {
        self.state = AnimalState::Walking;
        self.heading = heading;
        self.timer = seconds;
    }

    fn start_idle(&mut self) {
        self.state = AnimalState::Idle;
        self.timer = self.rng.range_f64(1.5, 4.5) as f32;
    }

    fn start_walking(&mut self) {
        self.state = AnimalState::Walking;
        self.heading = self.rng.range_f64(0.0, TAU);
        self.timer = self.rng.range_f64(1.5, 3.5) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 30.0;

    #[test]
    fn same_seed_same_decisions() {
        let mut a = AnimalBrain::new(0xDEAD_BEEF);
        let mut b = AnimalBrain::new(0xDEAD_BEEF);
        for _ in 0..600 {
            let ia = a.think(DT, true, false, false);
            let ib = b.think(DT, true, false, false);
            assert_eq!(ia, ib);
            assert_eq!(a.state(), b.state());
        }
    }

    #[test]
    fn eventually_walks_and_returns_to_idling() {
        let mut brain = AnimalBrain::new(11);
        let mut walked = false;
        let mut idled_after_walk = false;
        for _ in 0..900 {
            let intent = brain.think(DT, true, false, false);
            match brain.state() {
                AnimalState::Walking => {
                    assert!(intent.heading.is_some());
                    walked = true;
                }
                AnimalState::Idle => {
                    if walked {
                        idled_after_walk = true;
                    }
                    assert!(intent.heading.is_none());
                }
            }
        }
        assert!(walked, "pig never walked in 30 s");
        assert!(idled_after_walk, "pig never stopped walking");
    }

    #[test]
    fn blocked_pig_hops_only_when_grounded_and_dry() {
        let mut brain = AnimalBrain::new(3);
        // Walk until the state machine leaves the initial grazing pause.
        for _ in 0..300 {
            brain.think(DT, true, false, false);
            if brain.state() == AnimalState::Walking {
                break;
            }
        }
        assert_eq!(brain.state(), AnimalState::Walking);
        assert!(
            brain.think(0.0, true, false, true).jump,
            "grounded blocked pig should hop"
        );
        // Cooldown suppresses a second hop immediately after.
        assert!(!brain.think(0.0, true, false, true).jump);

        let mut wet = AnimalBrain::new(4);
        for _ in 0..300 {
            wet.think(DT, true, false, false);
            if wet.state() == AnimalState::Walking {
                break;
            }
        }
        assert!(
            !wet.think(0.0, true, true, true).jump,
            "swimming pig must not hop"
        );
        assert!(
            !wet.think(0.0, false, false, true).jump,
            "airborne pig must not hop"
        );
    }

    #[test]
    fn turn_around_moves_heading_and_walks() {
        let mut brain = AnimalBrain::new(7);
        let before = brain.heading();
        brain.turn_around();
        assert_eq!(brain.state(), AnimalState::Walking);
        let delta = (brain.heading() - before).rem_euclid(TAU);
        assert!(
            (delta - std::f64::consts::PI).abs() < 0.7,
            "turn should be roughly 180 degrees, got {delta}"
        );
    }
}

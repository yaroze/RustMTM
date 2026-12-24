//! Fan control as a state machine over the System Management Controller.
//!
//! Every setting is a lease: unless it is renewed in time, the fan goes back
//! to macOS. A fan that could not be given back is tried again on every
//! [`Fans::tick`] until it is.
//!
//! Since M3 macOS's `thermalmonitord` holds the fans and the controller
//! refuses others until `Ftst` is set; the daemon then takes some seconds to
//! let go. Setting a fan therefore only starts that, and `tick` finishes it.

use std::time::{Duration, Instant};

pub type Key = [u8; 4];

pub enum Refused {
    /// macOS holds the key for now.
    Held,
    Failed(String),
}

pub trait Controller {
    fn has(&self, key: Key) -> bool;
    fn read(&self, key: Key) -> Option<f64>;
    fn write(&self, key: Key, value: f64) -> Result<(), Refused>;
}

/// How long a setting lasts without being renewed.
pub const LEASE: Duration = Duration::from_secs(8);
/// Before this the daemon never lets go, and asking disturbs it.
const UNLOCK_WAIT: Duration = Duration::from_secs(3);
/// It takes up to 13 seconds.
const UNLOCK_LIMIT: Duration = Duration::from_secs(20);
/// How often a held fan is checked for having been taken back.
const VERIFY: Duration = Duration::from_secs(2);
/// After a failure fans stay with macOS for this long...
const REST: Duration = Duration::from_secs(60);
/// ...and after so many in a row until this program starts again: some Macs
/// refuse fan control after sleep until they are restarted.
const MOST_FAILURES: u32 = 5;
/// The policy accepts no lower duty.
const LEAST_PERCENT: f64 = 30.0;

const UNLOCK: Key = *b"Ftst";
/// Intel Macs: one bit per fan that is not automatic.
const FORCED: Key = *b"FS! ";

fn key(fan: u8, suffix: &[u8; 2]) -> Key {
    [b'F', b'0' + fan, suffix[0], suffix[1]]
}

/// Hotter than this, fans we hold run at full speed until it is cooler again.
const HOT: f64 = 105.0;
const COOL: f64 = 95.0;
/// So many checks in a row without any reading count as hot.
const MOST_MISSED: u32 = 2;

/// Whether the chip is too hot for the speed that was asked for.
#[derive(Debug, Default)]
pub struct Heat {
    hot: bool,
    missed: u32,
}

impl Heat {
    /// Takes the chip's readings of one check. Without any it is not known
    /// to be cool: one check may fail, more count as hot.
    pub fn check(&mut self, readings: impl IntoIterator<Item = f64>) -> bool {
        match readings.into_iter().reduce(f64::max) {
            Some(hottest) => {
                self.missed = 0;
                self.hot = hottest >= if self.hot { COOL } else { HOT };
            }
            None => {
                self.missed = self.missed.saturating_add(1);
                self.hot |= self.missed >= MOST_MISSED;
            }
        }
        self.hot
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// macOS drives it.
    Automatic,
    /// Waiting for macOS to let go.
    Unlocking {
        since: Instant,
    },
    Manual {
        written: f64,
        verified: Instant,
    },
}

#[derive(Debug, Clone, Copy)]
struct Lease {
    percent: f64,
    ends: Instant,
}

#[derive(Debug, Clone, Copy)]
pub struct Fan {
    pub index: u8,
    pub min_rpm: f64,
    pub max_rpm: f64,
    /// `F0Md`, or `F0md` as M5 calls it; `None` on Intel Macs.
    mode: Option<Key>,
    lease: Option<Lease>,
    phase: Phase,
}

impl Fan {
    fn read(c: &impl Controller, index: u8) -> Self {
        let rpm = |suffix| c.read(key(index, suffix)).unwrap_or(0.0).max(0.0);
        Self {
            index,
            min_rpm: rpm(b"Mn"),
            max_rpm: rpm(b"Mx"),
            mode: [key(index, b"Md"), key(index, b"md")]
                .into_iter()
                .find(|k| c.has(*k)),
            lease: None,
            phase: Phase::Automatic,
        }
    }

    /// The lowest duty that can be asked for: the fan's own minimum speed.
    pub fn min_percent(&self) -> f64 {
        if self.usable() {
            (self.min_rpm / self.max_rpm * 100.0)
                .ceil()
                .clamp(LEAST_PERCENT, 100.0)
        } else {
            LEAST_PERCENT
        }
    }

    /// Whether the controller gave limits to stay within.
    pub fn usable(&self) -> bool {
        self.max_rpm > 0.0 && self.min_rpm < self.max_rpm
    }

    fn target(&self, percent: f64) -> f64 {
        (self.max_rpm * percent / 100.0).clamp(self.min_rpm, self.max_rpm)
    }

    pub fn controlled(&self) -> bool {
        self.phase != Phase::Automatic
    }
}

#[derive(Debug)]
pub struct Fans {
    pub list: Vec<Fan>,
    /// `Ftst` is set by us.
    unlocked: bool,
    asleep: bool,
    /// Runs every controlled fan at full speed, whatever was asked.
    hot: bool,
    failures: u32,
    /// Why no fan can be set until then; without a time, until a restart.
    blocked: Option<(String, Option<Instant>)>,
}

impl Fans {
    pub fn new(c: &impl Controller) -> Self {
        let count = c.read(*b"FNum").unwrap_or(0.0).clamp(0.0, 10.0) as u8;
        Self {
            list: (0..count).map(|i| Fan::read(c, i)).collect(),
            unlocked: false,
            asleep: false,
            hot: false,
            failures: 0,
            blocked: None,
        }
    }

    /// Treats fans that are under manual control as ours, so the next tick
    /// gives them back: a copy of this program that was killed leaves them so.
    pub fn adopt(&mut self, c: &impl Controller, now: Instant) {
        self.unlocked = c.read(UNLOCK) == Some(1.0);
        for fan in &mut self.list {
            if is_manual(c, fan) {
                fan.phase = Phase::Manual {
                    written: 0.0,
                    verified: now,
                };
            }
        }
    }

    /// Whether any fan is, or is becoming, ours.
    pub fn controlling(&self) -> bool {
        self.unlocked || self.list.iter().any(Fan::controlled)
    }

    pub fn blocked(&self) -> Option<&str> {
        self.blocked.as_ref().map(|(why, _)| why.as_str())
    }

    pub fn set_hot(&mut self, hot: bool) {
        self.hot = hot;
    }

    /// Asks for `percent` of the fan's highest speed for the next [`LEASE`],
    /// or gives the fan back to macOS. An error means the fan is not, or no
    /// longer, under our control, unless it says that giving it back failed.
    pub fn set(
        &mut self,
        c: &impl Controller,
        index: u8,
        percent: Option<f64>,
        now: Instant,
    ) -> Result<(), String> {
        let blocked = self.blocked().map(str::to_owned);
        let asleep = self.asleep;
        let fan = self
            .list
            .iter_mut()
            .find(|f| f.index == index)
            .ok_or("No such fan")?;
        if let Some(percent) = percent {
            if let Some(why) = blocked {
                return Err(why);
            }
            if asleep {
                return Err("The Mac is going to sleep".into());
            }
            if !fan.usable() {
                return Err("The fan's limits are unknown".into());
            }
            if !(fan.min_percent()..=100.0).contains(&percent) {
                return Err(format!(
                    "This fan's duty must be between {:.0} and 100 percent",
                    fan.min_percent()
                ));
            }
        }
        fan.lease = percent.map(|percent| Lease {
            percent,
            ends: now + LEASE,
        });
        self.tick(c, now)
    }

    /// Gives every fan back, trying a few times.
    pub fn restore_all(&mut self, c: &impl Controller, now: Instant) -> Result<(), String> {
        for fan in &mut self.list {
            fan.lease = None;
        }
        let mut result = Ok(());
        for _ in 0..3 {
            result = self.tick(c, now);
            if !self.controlling() {
                return Ok(());
            }
        }
        result.and(Err("macOS did not take the fans back".into()))
    }

    /// Gives the fans back before the Mac sleeps, which resets the
    /// controller, and lets them be taken again afterwards.
    pub fn sleep(&mut self, c: &impl Controller, now: Instant) -> Result<(), String> {
        self.asleep = true;
        self.restore_all(c, now)
    }

    pub fn wake(&mut self) {
        self.asleep = false;
    }

    /// Moves every fan on towards what its lease says.
    pub fn tick(&mut self, c: &impl Controller, now: Instant) -> Result<(), String> {
        if let Some((_, Some(until))) = self.blocked
            && now >= until
        {
            self.blocked = None;
        }
        let mut trouble = None;
        for i in 0..self.list.len() {
            let fan = &mut self.list[i];
            fan.lease = fan.lease.filter(|l| now < l.ends);
            let Some(lease) = fan.lease else { continue };
            let percent = if self.hot { 100.0 } else { lease.percent };
            if let Err(why) = self.drive(c, i, percent, now) {
                trouble = Some(why);
                break;
            }
        }
        if let Some(why) = &trouble {
            // One fan refused: none is trusted to us any longer.
            for fan in &mut self.list {
                fan.lease = None;
            }
            self.failures += 1;
            let until = (self.failures < MOST_FAILURES).then(|| now + REST);
            let hint = if until.is_some() {
                "trying again in a minute"
            } else {
                "restart the Mac to try again"
            };
            self.blocked = Some((format!("{why}; {hint}"), until));
        }
        let restored = self.give_back(c);
        match (trouble, restored) {
            (Some(why), _) => Err(why),
            (None, r) => r,
        }
    }

    fn drive(
        &mut self,
        c: &impl Controller,
        i: usize,
        percent: f64,
        now: Instant,
    ) -> Result<(), String> {
        let fan = self.list[i];
        let target = fan.target(percent);
        match fan.phase {
            Phase::Automatic => match set_manual(c, &fan, true) {
                Ok(()) => self.take(c, i, target, now),
                Err(Refused::Held) if c.has(UNLOCK) => {
                    if !self.unlocked {
                        write(c, UNLOCK, 1.0)?;
                        self.unlocked = true;
                    }
                    self.list[i].phase = Phase::Unlocking { since: now };
                    Ok(())
                }
                Err(e) => Err(describe(e)),
            },
            Phase::Unlocking { since } => {
                let waited = now.duration_since(since);
                if waited < UNLOCK_WAIT {
                    return Ok(());
                }
                match set_manual(c, &fan, true) {
                    Ok(()) => self.take(c, i, target, now),
                    Err(Refused::Held) if waited < UNLOCK_LIMIT => Ok(()),
                    Err(e) => Err(describe(e)),
                }
            }
            Phase::Manual { written, verified } => {
                if now.duration_since(verified) >= VERIFY {
                    if !is_manual(c, &fan) {
                        // Taken back, such as by waking up: start over.
                        self.list[i].phase = Phase::Automatic;
                        return Ok(());
                    }
                    self.list[i].phase = Phase::Manual {
                        written,
                        verified: now,
                    };
                }
                if (target - written).abs() < 1.0 {
                    return Ok(());
                }
                write(c, key(fan.index, b"Tg"), target)?;
                self.list[i].phase = Phase::Manual {
                    written: target,
                    verified: now,
                };
                Ok(())
            }
        }
    }

    /// The fan is ours: gives it its first speed.
    fn take(
        &mut self,
        c: &impl Controller,
        i: usize,
        target: f64,
        now: Instant,
    ) -> Result<(), String> {
        // Ours even if the speed is refused: it must be given back.
        self.list[i].phase = Phase::Manual {
            written: 0.0,
            verified: now,
        };
        write(c, key(self.list[i].index, b"Tg"), target)?;
        self.list[i].phase = Phase::Manual {
            written: target,
            verified: now,
        };
        self.failures = 0;
        Ok(())
    }

    /// Returns fans without a lease, and the unlock once no fan needs it.
    fn give_back(&mut self, c: &impl Controller) -> Result<(), String> {
        let mut result = Ok(());
        for fan in &mut self.list {
            if fan.lease.is_some() || fan.phase == Phase::Automatic {
                continue;
            }
            match set_manual(c, fan, false) {
                Ok(()) => fan.phase = Phase::Automatic,
                // macOS holds it already.
                Err(Refused::Held) => fan.phase = Phase::Automatic,
                Err(e) => result = Err(format!("Giving the fan back: {}", describe(e))),
            }
        }
        if self.unlocked && !self.list.iter().any(Fan::controlled) {
            match write(c, UNLOCK, 0.0) {
                Ok(()) => self.unlocked = false,
                Err(e) => result = Err(format!("Giving the fans back: {e}")),
            }
        }
        result
    }
}

fn describe(e: Refused) -> String {
    match e {
        Refused::Held => "macOS did not let go of the fans".into(),
        Refused::Failed(why) => why,
    }
}

fn write(c: &impl Controller, key: Key, value: f64) -> Result<(), String> {
    c.write(key, value).map_err(describe)
}

fn set_manual(c: &impl Controller, fan: &Fan, manual: bool) -> Result<(), Refused> {
    if let Some(mode) = fan.mode {
        return c.write(mode, f64::from(u8::from(manual)));
    }
    let bits = c
        .read(FORCED)
        .ok_or_else(|| Refused::Failed("This Mac offers no fan control".into()))?;
    let bit = 1u16 << fan.index;
    let bits = if manual {
        bits as u16 | bit
    } else {
        bits as u16 & !bit
    };
    c.write(FORCED, f64::from(bits))
}

fn is_manual(c: &impl Controller, fan: &Fan) -> bool {
    match fan.mode {
        Some(mode) => c.read(mode) == Some(1.0),
        None => c
            .read(FORCED)
            .is_some_and(|bits| bits as u16 & (1 << fan.index) != 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    /// A Mac with two fans.
    struct Fake {
        keys: RefCell<HashMap<Key, f64>>,
        /// Mode writes are refused until `Ftst` was set this many polls ago.
        patience: Cell<Option<u32>>,
        polls: Cell<u32>,
        broken: Cell<bool>,
    }

    impl Fake {
        fn new(keys: &[(&[u8; 4], f64)]) -> Self {
            let mut map: HashMap<Key, f64> = keys.iter().map(|(k, v)| (**k, *v)).collect();
            map.insert(*b"FNum", 2.0);
            for fan in 0..2 {
                map.insert(key(fan, b"Mn"), 1200.0);
                map.insert(key(fan, b"Mx"), 6000.0);
                map.insert(key(fan, b"Tg"), 1200.0);
            }
            Self {
                keys: map.into(),
                patience: None.into(),
                polls: 0.into(),
                broken: false.into(),
            }
        }

        fn m1() -> Self {
            Self::new(&[(b"F0Md", 0.0), (b"F1Md", 0.0)])
        }

        fn m4() -> Self {
            let f = Self::new(&[(b"F0Md", 3.0), (b"F1Md", 3.0), (b"Ftst", 0.0)]);
            f.patience.set(Some(5));
            f
        }

        fn intel() -> Self {
            Self::new(&[(b"FS! ", 0.0)])
        }

        fn get(&self, key: &[u8; 4]) -> f64 {
            self.keys.borrow()[key]
        }
    }

    impl Controller for Fake {
        fn has(&self, key: Key) -> bool {
            self.keys.borrow().contains_key(&key)
        }

        fn read(&self, key: Key) -> Option<f64> {
            self.keys.borrow().get(&key).copied()
        }

        fn write(&self, key: Key, value: f64) -> Result<(), Refused> {
            if self.broken.get() {
                return Err(Refused::Failed("broken".into()));
            }
            let mode = key[2..] == *b"Md";
            if let Some(patience) = self.patience.get()
                && mode
                && value == 1.0
            {
                if self.get(&UNLOCK) != 1.0 {
                    return Err(Refused::Held);
                }
                self.polls.set(self.polls.get() + 1);
                if self.polls.get() < patience {
                    return Err(Refused::Held);
                }
            }
            assert!(!matches!(&key[2..], b"Mn" | b"Mx"), "limits are read only");
            self.keys.borrow_mut().insert(key, value);
            Ok(())
        }
    }

    const TICK: Duration = Duration::from_millis(100);

    #[test]
    fn sets_a_speed_within_the_fans_limits_and_gives_it_back() {
        let (c, now) = (Fake::m1(), Instant::now());
        let mut fans = Fans::new(&c);
        assert_eq!(fans.list[0].min_percent(), 30.0);
        fans.set(&c, 0, Some(50.0), now).unwrap();
        assert_eq!((c.get(b"F0Md"), c.get(b"F0Tg")), (1.0, 3000.0));
        assert_eq!(c.get(b"F1Md"), 0.0, "the other is left alone");
        assert!(fans.set(&c, 0, Some(20.0), now).is_err());
        assert!(fans.set(&c, 0, Some(f64::NAN), now).is_err());
        assert!(fans.set(&c, 7, Some(50.0), now).is_err());
        fans.set(&c, 0, None, now).unwrap();
        assert_eq!(c.get(b"F0Md"), 0.0);
        assert!(!fans.controlling());
    }

    #[test]
    fn a_lease_that_is_not_renewed_ends() {
        let (c, now) = (Fake::m1(), Instant::now());
        let mut fans = Fans::new(&c);
        fans.set(&c, 0, Some(50.0), now).unwrap();
        fans.set(&c, 0, Some(60.0), now + LEASE / 2).unwrap();
        fans.tick(&c, now + LEASE).unwrap();
        assert_eq!(c.get(b"F0Tg"), 3600.0);
        assert_eq!(c.get(b"F0Md"), 1.0);
        fans.tick(&c, now + LEASE * 3 / 2).unwrap();
        assert_eq!(c.get(b"F0Md"), 0.0);
    }

    #[test]
    fn a_fan_that_cannot_be_given_back_is_tried_again() {
        let (c, now) = (Fake::m1(), Instant::now());
        let mut fans = Fans::new(&c);
        fans.set(&c, 0, Some(50.0), now).unwrap();
        c.broken.set(true);
        assert!(fans.set(&c, 0, None, now).is_err());
        assert!(fans.restore_all(&c, now).is_err());
        assert!(fans.controlling());
        c.broken.set(false);
        fans.tick(&c, now).unwrap();
        assert_eq!(c.get(b"F0Md"), 0.0);
        assert!(!fans.controlling());
    }

    #[test]
    fn unlocks_newer_macs_without_blocking() {
        let (c, start) = (Fake::m4(), Instant::now());
        let mut fans = Fans::new(&c);
        for fan in 0..2 {
            fans.set(&c, fan, Some(50.0), start).unwrap();
        }
        assert_eq!((c.get(b"Ftst"), c.get(b"F0Md")), (1.0, 3.0));
        let mut now = start;
        while c.get(b"F0Md") != 1.0 || c.get(b"F1Md") != 1.0 {
            now += TICK;
            assert!(now < start + UNLOCK_LIMIT);
            fans.set(&c, 0, Some(50.0), now).unwrap();
            fans.set(&c, 1, Some(50.0), now).unwrap();
        }
        assert!(now >= start + UNLOCK_WAIT);
        assert_eq!(c.get(b"F0Tg"), 3000.0);
        // The unlock stays while either is ours.
        fans.set(&c, 0, None, now).unwrap();
        assert_eq!((c.get(b"Ftst"), c.get(b"F0Md")), (1.0, 0.0));
        fans.set(&c, 1, None, now).unwrap();
        assert_eq!((c.get(b"Ftst"), c.get(b"F1Md")), (0.0, 0.0));
    }

    #[test]
    fn gives_up_on_a_mac_that_never_lets_go() {
        let (c, mut now) = (Fake::m4(), Instant::now());
        c.patience.set(Some(u32::MAX));
        let mut fans = Fans::new(&c);
        for round in 1..=MOST_FAILURES {
            let mut result = Ok(());
            while result.is_ok() {
                now += TICK;
                result = fans.set(&c, 0, Some(50.0), now);
            }
            assert_eq!(c.get(b"Ftst"), 0.0, "handed back");
            assert!(!fans.controlling());
            assert!(fans.set(&c, 0, Some(50.0), now).is_err(), "resting");
            now += REST;
            fans.tick(&c, now).unwrap();
            assert_eq!(fans.blocked().is_some(), round == MOST_FAILURES);
        }
        now += REST * 100;
        assert!(fans.set(&c, 0, Some(50.0), now).is_err());
    }

    #[test]
    fn hands_back_for_sleep_and_starts_over_when_taken() {
        let (c, now) = (Fake::m1(), Instant::now());
        let mut fans = Fans::new(&c);
        fans.set(&c, 0, Some(50.0), now).unwrap();
        fans.sleep(&c, now).unwrap();
        assert_eq!(c.get(b"F0Md"), 0.0);
        assert!(fans.set(&c, 0, Some(50.0), now).is_err());
        fans.wake();
        fans.set(&c, 0, Some(50.0), now).unwrap();
        assert_eq!(c.get(b"F0Md"), 1.0);
        // Something else resets the mode.
        c.keys.borrow_mut().insert(*b"F0Md", 0.0);
        fans.tick(&c, now + VERIFY).unwrap();
        fans.tick(&c, now + VERIFY).unwrap();
        assert_eq!(c.get(b"F0Md"), 1.0);
    }

    #[test]
    fn heat_runs_controlled_fans_at_full_speed() {
        let (c, now) = (Fake::m1(), Instant::now());
        let mut fans = Fans::new(&c);
        fans.set(&c, 0, Some(40.0), now).unwrap();
        fans.set_hot(true);
        fans.tick(&c, now).unwrap();
        assert_eq!((c.get(b"F0Tg"), c.get(b"F1Md")), (6000.0, 0.0));
        fans.set_hot(false);
        fans.tick(&c, now).unwrap();
        assert_eq!(c.get(b"F0Tg"), 2400.0);
    }

    #[test]
    fn a_chip_without_readings_counts_as_hot() {
        let mut heat = Heat::default();
        assert!(!heat.check([60.0, 104.0]));
        assert!(heat.check([60.0, 105.0]));
        assert!(heat.check([96.0]), "until it is cooler");
        assert!(!heat.check([94.0]));
        assert!(!heat.check([]), "one check may fail");
        assert!(heat.check([]));
        assert!(!heat.check([50.0]));
    }

    #[test]
    fn intel_macs_have_one_bit_per_fan() {
        let (c, now) = (Fake::intel(), Instant::now());
        let mut fans = Fans::new(&c);
        fans.set(&c, 1, Some(50.0), now).unwrap();
        assert_eq!(c.get(b"FS! "), 2.0);
        fans.set(&c, 0, Some(50.0), now).unwrap();
        assert_eq!(c.get(b"FS! "), 3.0);
        fans.set(&c, 1, None, now).unwrap();
        assert_eq!(c.get(b"FS! "), 1.0);
    }

    #[test]
    fn cleans_up_after_a_killed_copy() {
        let (c, now) = (Fake::m4(), Instant::now());
        for k in [b"Ftst", b"F0Md", b"F1Md"] {
            c.keys.borrow_mut().insert(*k, 1.0);
        }
        let mut fans = Fans::new(&c);
        fans.adopt(&c, now);
        fans.restore_all(&c, now).unwrap();
        for k in [b"Ftst", b"F0Md", b"F1Md"] {
            assert_eq!(c.get(k), 0.0);
        }
    }
}

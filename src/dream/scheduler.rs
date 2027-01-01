use super::*;
#[derive(Serialize, Deserialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Settings {
    pub enabled: bool,
    pub light: u64,
    pub rem: u64,
    pub deep: u64,
    pub budget: u32,
    pub ac_only: bool,
    pub memories: bool,
    pub projects: Vec<String>,
    pub provider: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            light: 10,
            rem: 30,
            deep: 60,
            budget: 20,
            ac_only: true,
            memories: false,
            projects: vec![],
            provider: String::new(),
        }
    }
}
impl Settings {
    pub fn allowed(&self, cfg: &crate::config::Config) -> bool {
        self.memories && cfg.is_llm_configured() && self.provider == provider(cfg)
    }
}
pub(super) fn provider(cfg: &crate::config::Config) -> String {
    hash((&cfg.llm.base_url, &cfg.llm.model))
}
#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(default)]
pub(super) struct Progress {
    pub idle: u64,
    pub day: i32,
    pub calls: u32,
    pub batches: BTreeMap<String, u32>,
    pub weekly: i64,
    pub paused: bool,
    pub done: u64,
    pub failed: u64,
    pub counts: BTreeMap<String, u64>,
}
impl Progress {
    pub fn rotate(&mut self, day: i32) {
        if day > self.day {
            self.day = day;
            self.calls = 0;
            self.batches.clear()
        }
    }
    pub fn gate(&self, opt: &Settings, stage: &str, manual: bool) -> bool {
        manual
            || self.idle
                >= 60
                    * match stage {
                        "quick" | "exact" => 1,
                        "light" => opt.light,
                        "rem" => opt.rem,
                        _ => opt.deep,
                    }
    }
}
pub(super) fn day() -> i32 {
    use chrono::Datelike;
    chrono::Local::now().date_naive().num_days_from_ce()
}
pub(super) fn settings(tx: &ReadTransaction) -> Result<Settings> {
    Ok(get(tx, STATE, "settings")?.unwrap_or_default())
}
pub(super) fn progress(tx: &ReadTransaction) -> Result<Progress> {
    let mut p = get::<Progress>(tx, STATE, "progress")?.unwrap_or_default();
    p.rotate(day());
    Ok(p)
}
pub(super) fn update(
    tx: &WriteTransaction,
    f: impl FnOnce(&mut Progress) -> Result<()>,
) -> Result<()> {
    let mut p = current::<Progress>(tx, STATE, "progress")?.unwrap_or_default();
    p.rotate(day());
    f(&mut p)?;
    put(tx, STATE, "progress", &p)
}
pub struct Runtime {
    pub(super) note: Mutex<String>,
    pub(super) wake: tokio::sync::Notify,
    pub(super) cancel: tokio::sync::watch::Sender<u64>,
    pub(super) manual: std::sync::atomic::AtomicBool,
    pub(super) last: Mutex<Instant>,
    busy: AtomicUsize,
}
impl Default for Runtime {
    fn default() -> Self {
        Self {
            note: Mutex::new("等待空闲".into()),
            wake: Default::default(),
            cancel: tokio::sync::watch::channel(0).0,
            manual: Default::default(),
            last: Mutex::new(Instant::now()),
            busy: Default::default(),
        }
    }
}
pub struct Activity<'a>(&'a Runtime, bool);
impl Drop for Activity<'_> {
    fn drop(&mut self) {
        if self.1 {
            *self.0.last.lock().unwrap() = Instant::now();
        }
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}
impl Runtime {
    pub fn busy(&self, user: bool) -> Activity<'_> {
        self.busy.fetch_add(1, Ordering::SeqCst);
        if user {
            *self.last.lock().unwrap() = Instant::now();
        }
        Activity(self, user)
    }
    pub fn interrupt(&self) {
        self.cancel.send_modify(|n| *n += 1);
        self.manual.store(false, Ordering::SeqCst);
    }
    fn status(&self, s: &str) {
        *self.note.lock().unwrap() = s.to_owned()
    }
    fn blocked(&self, state: &AppState, manual: bool) -> bool {
        self.busy.load(Ordering::SeqCst) > 0
            || state.vectors.extraction_busy.load(Ordering::SeqCst)
            || state.import_manager.status().status == "running"
            || (!manual && self.last.lock().unwrap().elapsed().as_secs() < 60)
    }
}

#[derive(Default)]
struct Resources {
    previous: Option<(u64, u64)>,
    low: u8,
    running: bool,
}
impl Resources {
    fn permit(&mut self, sample: Option<(u64, u64, bool, bool)>, ac_only: bool) -> bool {
        let Some((total, idle, mem, ac)) = sample else {
            self.low = 0;
            self.running = false;
            return false;
        };
        let Some((t, i)) = self.previous.replace((total, idle)) else {
            return false;
        };
        let elapsed = total.saturating_sub(t);
        let busy = 100. - (idle.saturating_sub(i) as f64 * 100. / elapsed.max(1) as f64);
        if !mem || (!ac && ac_only) || busy > 60. || elapsed == 0 {
            self.low = 0;
            self.running = false
        } else if busy < 30. {
            self.low = self.low.saturating_add(1);
            self.running |= self.low >= 2
        } else {
            self.low = 0
        }
        self.running
    }
}
#[cfg(windows)]
fn sample() -> Option<(u64, u64, bool, bool)> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
        },
    };
    fn ticks(v: FILETIME) -> u64 {
        (v.dwHighDateTime as u64) << 32 | v.dwLowDateTime as u64
    }
    // SAFETY: Windows writes fixed size POD values into initialized stack buffers.
    unsafe {
        let mut p: SYSTEM_POWER_STATUS = std::mem::zeroed();
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of_val(&m) as u32;
        let mut i: FILETIME = std::mem::zeroed();
        let mut k = i;
        let mut u = i;
        if GetSystemTimes(&mut i, &mut k, &mut u) == 0
            || GlobalMemoryStatusEx(&mut m) == 0
            || GetSystemPowerStatus(&mut p) == 0
        {
            return None;
        }
        Some((
            ticks(k) + ticks(u),
            ticks(i),
            m.ullAvailPhys >= 1 << 30,
            p.ACLineStatus == 1,
        ))
    }
}
#[cfg(not(windows))]
fn sample() -> Option<(u64, u64, bool, bool)> {
    None
}

#[derive(Default)]
struct Clock {
    last_tick: Option<Instant>,
    window: Option<Instant>,
    credit: u64,
}
impl Clock {
    fn tick(&mut self, now: Instant, last: Instant, blocked: bool) -> u64 {
        let dt = self
            .last_tick
            .replace(now)
            .map(|t| now.duration_since(t).as_secs())
            .unwrap_or(0);
        if blocked || dt > 35 {
            self.window = None;
            self.credit = 0;
            return 0;
        }
        let start = self.window.get_or_insert(last);
        if last > *start {
            *start = last;
            self.credit = 0
        }
        let elapsed = now.duration_since(*start).as_secs();
        if elapsed < 60 {
            return 0;
        }
        let delta = elapsed.saturating_sub(self.credit);
        self.credit = elapsed;
        delta
    }
}
#[derive(Default)]
struct Scheduler {
    clock: Clock,
    resources: Resources,
    heavy: bool,
    pending: u64,
}

const SAMPLE: Duration = Duration::from_secs(15);

impl Scheduler {
    fn advance(
        &mut self,
        state: &AppState,
        opt: &Settings,
        blocked: bool,
        waiting: bool,
        p: &mut Progress,
    ) -> Result<()> {
        self.heavy = self.resources.permit(sample(), opt.ac_only);
        let now = Instant::now();
        let mut last = state.store.dream.last.lock().unwrap();
        if blocked
            || self
                .clock
                .last_tick
                .is_some_and(|t| now.duration_since(t).as_secs() > 35)
        {
            *last = now;
        }
        let elapsed = self.clock.tick(now, (*last).min(now), blocked);
        drop(last);
        if waiting || p.idle >= opt.deep * 60 {
            return Ok(());
        }
        self.pending += elapsed;
        if self.pending >= 60 {
            p.idle = (p.idle + self.pending).min(opt.deep * 60);
            self.pending = 0;
            state.store.change(|tx| {
                update(tx, |x| {
                    x.idle = p.idle;
                    Ok(())
                })
            })?;
        }
        Ok(())
    }

    async fn step(&mut self, state: &AppState, tick: bool) -> Result<()> {
        let rt = &state.store.dream;
        let mut cancelled = rt.cancel.subscribe();
        let (opt, mut p, waiting) = {
            let tx = state.store.read()?;
            let p = progress(&tx)?;
            let waiting = tx.open_table(JOBS).map_err(err)?.is_empty().map_err(err)?
                && now_ms() - p.weekly < 7 * 86_400_000;
            (settings(&tx)?, p, waiting)
        };
        let manual = rt.manual.load(Ordering::SeqCst);
        let stopped = p.paused || (!opt.enabled && !manual);
        if tick {
            self.advance(
                state,
                &opt,
                rt.blocked(state, true) || stopped,
                waiting,
                &mut p,
            )?
        }
        if stopped {
            rt.status(if p.paused {
                "已暂停"
            } else {
                "自动整理已关闭"
            });
            return Ok(());
        }
        if waiting && !manual {
            rt.status("整理完成 · 等待新数据");
            return Ok(());
        }
        if rt.blocked(state, manual) {
            rt.status("等待前台任务结束或连续空闲一分钟");
            return Ok(());
        }
        let start = Instant::now();
        for _ in 0..50 {
            if cancelled.has_changed().unwrap_or(true) || rt.blocked(state, manual) {
                break;
            }
            let s = state.clone();
            let o = opt.clone();
            let heavy = self.heavy;
            let prepared =
                tokio::task::spawn_blocking(move || worker::prepare(&s, &o, manual, heavy))
                    .await
                    .map_err(err)??;
            if cancelled.has_changed().unwrap_or(true) || rt.blocked(state, manual) {
                break;
            }
            let Some(task) = prepared else {
                let tx = state.store.read()?;
                let limited = opt.memories
                    && progress(&tx)?.calls >= opt.budget
                    && !tx.open_table(JOBS).map_err(err)?.is_empty().map_err(err)?;
                drop(tx);
                if !limited && (manual || heavy && p.idle >= opt.deep * 60) {
                    state.store.change(|tx| {
                        update(tx, |p| {
                            p.idle = 0;
                            Ok(())
                        })
                    })?;
                    self.pending = 0;
                }
                rt.manual.store(false, Ordering::SeqCst);
                rt.status(if limited {
                    "模型预算已用完"
                } else if !manual && !heavy {
                    "轻量模式 · 等待低负载、交流电源或手动运行"
                } else {
                    "等待下一阶段或新数据"
                });
                break;
            };
            rt.status(&format!("整理中 · {}", task.job.stage));
            tokio::select! {
                biased;
                _=cancelled.changed()=>break,
                r=worker::perform(state,task,&opt)=>r?
            }
            if start.elapsed() >= SAMPLE {
                break;
            }
        }
        Ok(())
    }
}

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let rt = &state.store.dream;
        let mut scheduler = Scheduler::default();
        let mut timer = tokio::time::interval(SAMPLE);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let tick = tokio::select! {_=timer.tick()=>true,_=rt.wake.notified()=>false};
            if scheduler.step(&state, tick).await.is_err() {
                rt.status("整理失败 · 稍后重试")
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accumulated_idle_excludes_work_and_sleep() {
        let base = Instant::now();
        let at = |seconds| base + Duration::from_secs(seconds);
        let mut c = Clock::default();
        let mut p = Progress::default();
        let opt = Settings::default();
        for (start, end, stage) in [(0, 720, "light"), (2400, 3600, "rem"), (5400, 7200, "deep")] {
            for t in (start..=end).step_by(15) {
                p.idle += c.tick(at(t), at(start), false)
            }
            assert!(p.gate(&opt, stage, false));
        }
        assert_eq!(p.idle, 3720);
        assert_eq!(c.tick(at(12000), at(7200), false), 0);
        assert_eq!(c.tick(at(12015), at(12000), true), 0);
    }
    #[test]
    fn sampling_hysteresis_and_daily_quota() {
        let mut r = Resources::default();
        let mut total = 0;
        let mut idle = 0;
        let mut gate = |free, mem, ac| {
            total += 100;
            idle += free;
            r.permit(Some((total, idle, mem, ac)), true)
        };
        assert!(!gate(95, true, true));
        assert!(!gate(95, true, true));
        assert!(gate(90, true, true));
        assert!(gate(55, true, true));
        assert!(!gate(30, true, true));
        assert!(!gate(90, true, false));
        assert!(!gate(95, false, true));
        assert!(!r.permit(None, true));
        let mut p = Progress {
            calls: 20,
            day: 10,
            ..Default::default()
        };
        p.rotate(9);
        p.rotate(10);
        assert_eq!(p.calls, 20);
        p.rotate(11);
        assert_eq!(p.calls, 0);
    }
}

//! Who may convert, and when.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

/// First come, first served.
pub struct Queue {
    jobs: usize,
    state: Mutex<Waiting>,
}

#[derive(Default)]
struct Waiting {
    running: usize,
    next_id: u64,
    line: VecDeque<(u64, watch::Sender<usize>)>,
}

/// A place in the queue, given back when dropped.
pub struct Ticket {
    queue: Arc<Queue>,
    id: u64,
    ahead: watch::Receiver<usize>,
}

impl Queue {
    pub fn new(jobs: usize) -> Arc<Self> {
        Arc::new(Self { jobs, state: Mutex::default() })
    }

    pub fn waiting(&self) -> usize {
        self.state.lock().unwrap().line.len()
    }

    pub fn join(self: &Arc<Self>) -> Ticket {
        let mut state = self.state.lock().unwrap();
        let id = state.next_id;
        state.next_id += 1;
        let (tell, ahead) = watch::channel(usize::MAX);
        state.line.push_back((id, tell));
        self.advance(&mut state);
        Ticket { queue: self.clone(), id, ahead }
    }

    fn advance(&self, state: &mut Waiting) {
        while state.running < self.jobs
            && let Some((_, tell)) = state.line.pop_front()
        {
            tell.send_replace(0);
            state.running += 1;
        }
        for (i, (_, tell)) in state.line.iter().enumerate() {
            tell.send_replace(i + state.running);
        }
    }
}

impl Ticket {
    /// Waits for this ticket's turn, reporting how many are ahead of it.
    pub async fn turn(&mut self, mut report: impl FnMut(usize)) {
        loop {
            let ahead = *self.ahead.borrow_and_update();
            if ahead == 0 {
                return;
            }
            report(ahead);
            // the sender is dropped only after it says 0
            let _ = self.ahead.changed().await;
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.queue.state.lock().unwrap();
        if *self.ahead.borrow() == 0 {
            state.running -= 1;
        } else {
            state.line.retain(|(id, _)| *id != self.id);
        }
        self.queue.advance(&mut state);
    }
}

const HOUR: Duration = Duration::from_secs(3600);

/// What each address has open and did in the last hour.
#[derive(Default)]
pub struct Visitors(Mutex<HashMap<IpAddr, Visitor>>);

#[derive(Default)]
pub struct Visitor {
    pub sockets: u32,
    pub active: u32,
    pub conversions: Vec<Instant>,
    pub saves: Vec<Instant>,
}

/// One of something a visitor may have few of, given back when dropped.
pub struct Slot {
    visitors: Arc<Visitors>,
    ip: IpAddr,
    count: fn(&mut Visitor) -> &mut u32,
}

impl Visitors {
    pub fn take(self: &Arc<Self>, ip: IpAddr, most: u32, count: fn(&mut Visitor) -> &mut u32) -> Option<Slot> {
        let mut all = self.0.lock().unwrap();
        let used = count(all.entry(ip).or_default());
        if *used >= most {
            return None;
        }
        *used += 1;
        Some(Slot { visitors: self.clone(), ip, count })
    }

    /// Notes one more event unless there were `most` in the last hour.
    pub fn allow(&self, ip: IpAddr, most: usize, events: fn(&mut Visitor) -> &mut Vec<Instant>) -> bool {
        let mut all = self.0.lock().unwrap();
        let events = events(all.entry(ip).or_default());
        events.retain(|at| at.elapsed() < HOUR);
        let allowed = events.len() < most;
        if allowed {
            events.push(Instant::now());
        }
        allowed
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut all = self.visitors.0.lock().unwrap();
        if let Some(visitor) = all.get_mut(&self.ip) {
            *(self.count)(visitor) -= 1;
        }
        let recent = |events: &[Instant]| events.last().is_some_and(|at| at.elapsed() < HOUR);
        all.retain(|_, v| v.sockets + v.active > 0 || recent(&v.conversions) || recent(&v.saves));
    }
}

/// One home usually has a whole /64 of IPv6 addresses.
pub fn same_visitor(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64).into(),
        v4 => v4,
    }
}

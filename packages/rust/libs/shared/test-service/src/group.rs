//! Every started service receives exactly one stop request. Failures can
//! arrive during shutdown, including multiple reports for the same service.
pub(super) trait Stop {
    fn stop(&self);
}

#[derive(Clone)]
pub(super) struct Group<T> {
    pub members: Vec<T>,
    failures: Vec<Option<&'static str>>,
    waiting: usize,
    stopped: bool,
}

impl<T: Stop> Group<T> {
    pub fn new() -> Self {
        Self {
            members: vec![],
            failures: vec![],
            waiting: 0,
            stopped: false,
        }
    }

    pub fn expect(&mut self, count: usize) {
        self.waiting = count;
    }

    pub fn start(&mut self, member: T) {
        self.members.push(member);
        self.failures.push(None);
    }

    pub fn ready(&mut self) {
        self.waiting -= 1;
    }

    pub fn can_execute(&self) -> bool {
        self.waiting == 0 && !self.stopped
    }

    pub fn signal(&mut self, forward: impl FnOnce()) {
        if self.can_execute() {
            forward();
        } else {
            self.stop();
        }
    }

    pub fn fail(&mut self, id: usize, reason: &'static str) {
        self.failures[id].get_or_insert(reason);
        self.stop();
    }

    pub fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            for member in &self.members {
                member.stop();
            }
        }
    }

    pub fn errors(&self) -> impl Iterator<Item = (usize, &'static str)> {
        self.failures
            .iter()
            .enumerate()
            .filter_map(|(id, error)| Some((id, (*error)?)))
    }
}

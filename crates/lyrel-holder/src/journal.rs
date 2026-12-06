use std::collections::VecDeque;

use lyrel_wire::holder::{Event, Position};
use lyrel_wire::terminal::Size;

const MAX_PAGE: usize = 32 * 1024;
const RESIZE_COST: usize = 64;

pub(crate) struct Journal {
    records: VecDeque<(Position, Event)>,
    pub(crate) first: Position,
    pub(crate) first_size: Size,
    pub(crate) head: Position,
    pub(crate) size: Size,
    used: usize,
    limit: usize,
    pub(crate) pinned: Option<Position>,
}

impl Journal {
    pub(crate) fn new(size: Size, limit: usize) -> Self {
        Self {
            records: VecDeque::new(),
            first: Position::INITIAL,
            first_size: size,
            head: Position::INITIAL,
            size,
            used: 0,
            limit,
            pinned: None,
        }
    }

    pub(crate) fn room(&mut self, len: usize) -> bool {
        let Some(pin) = self.pinned else { return true };
        while self.used.saturating_add(len) > self.limit && !self.records.is_empty() {
            let next = self
                .records
                .get(1)
                .map_or(self.head, |(position, _)| *position);
            if !pin.covers(next) {
                break;
            }
            self.evict_first();
        }
        self.used.saturating_add(len) <= self.limit
    }

    pub(crate) fn output(&mut self, data: &[u8]) {
        let start = self.head;
        self.head.next_needed += data.len() as u64;
        self.push(
            start,
            Event::Output {
                start: start.next_needed,
                bytes: data.to_vec(),
            },
            data.len() + 64,
        );
    }

    pub(crate) fn can_resize(&mut self) -> bool {
        self.room(RESIZE_COST)
    }

    pub(crate) fn resize(&mut self, size: Size) {
        let start = self.head;
        self.head.last_resize += 1;
        self.size = size;
        self.push(
            start,
            Event::Resize {
                offset: start.next_needed,
                serial: self.head.last_resize,
                size,
            },
            RESIZE_COST,
        );
    }

    fn push(&mut self, start: Position, event: Event, cost: usize) {
        self.used += cost;
        self.records.push_back((start, event));
        while self.used > self.limit {
            self.evict_first();
        }
    }

    fn evict_first(&mut self) {
        let (start, removed) = self.records.pop_front().unwrap();
        self.first = start;
        match removed {
            Event::Output { bytes, .. } => {
                self.used -= bytes.len() + 64;
                self.first.next_needed += bytes.len() as u64;
            }
            Event::Resize { serial, size, .. } => {
                self.used -= RESIZE_COST;
                self.first.last_resize = serial;
                self.first_size = size;
            }
        }
    }

    fn locate(&self, from: Position) -> Option<(usize, usize)> {
        if from == self.head {
            return Some((self.records.len(), 0));
        }
        if !from.covers(self.first) || !self.head.covers(from) {
            return None;
        }
        let next = self
            .records
            .partition_point(|(position, _)| from.covers(*position));
        let index = next.checked_sub(1)?;
        let (position, event) = &self.records[index];
        if *position == from {
            return Some((index, 0));
        }
        if let Event::Output { bytes, .. } = event
            && position.last_resize == from.last_resize
        {
            let skip = from.next_needed - position.next_needed;
            if skip < bytes.len() as u64 {
                return Some((index, skip as usize));
            }
        }
        None
    }

    pub(crate) fn contains(&self, position: Position) -> bool {
        self.locate(position).is_some()
    }

    pub(crate) fn page(&self, from: Position) -> Vec<Event> {
        let from = if from.next_needed < self.first.next_needed
            || from.last_resize < self.first.last_resize
        {
            self.first
        } else {
            from
        };
        let Some((start, mut skip)) = self.locate(from) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let mut cost = 0;
        for (_, event) in self.records.iter().skip(start) {
            let (record, size) = match event {
                Event::Output { start, bytes } => (
                    Event::Output {
                        start: *start + skip as u64,
                        bytes: bytes[skip..].to_vec(),
                    },
                    bytes.len() - skip,
                ),
                Event::Resize {
                    offset,
                    serial,
                    size,
                } => (
                    Event::Resize {
                        offset: *offset,
                        serial: *serial,
                        size: *size,
                    },
                    RESIZE_COST,
                ),
            };
            skip = 0;
            events.push(record);
            cost += size;
            if cost >= MAX_PAGE {
                break;
            }
        }
        events
    }
}

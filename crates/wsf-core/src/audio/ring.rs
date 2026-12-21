//! Samples from one writer thread to one reader thread without a lock, an
//! allocation or a wake: what a device's real-time callback and a thread of
//! `wsf` hand each other (D52). Plain atomics, no `unsafe`.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// Samples as the bits of `f32`s. One writer and one reader at a time.
pub struct Ring {
    samples: Box<[AtomicU32]>,
    /// Samples written and read since the start; what lies between waits.
    written: AtomicUsize,
    read: AtomicUsize,
    /// Set by the writer: the reader skips everything before it.
    skip: AtomicUsize,
}

impl Ring {
    pub fn new(capacity: usize) -> Ring {
        Ring {
            samples: (0..capacity.max(1)).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            skip: AtomicUsize::new(0),
        }
    }

    pub fn capacity(&self) -> usize {
        self.samples.len()
    }

    /// Where the reader stands, after what the writer told it to skip.
    fn start(&self) -> usize {
        let read = self.read.load(Ordering::Acquire);
        read.max(self.skip.load(Ordering::Acquire))
    }

    /// The writer's side: samples written and not read yet.
    pub fn len(&self) -> usize {
        let written = self.written.load(Ordering::Relaxed);
        written - self.start().min(written)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The writer's side. Returns false, writing nothing, when there is no
    /// room for all of `samples`.
    pub fn push(&self, samples: &[f32]) -> bool {
        let capacity = self.samples.len();
        let written = self.written.load(Ordering::Relaxed);
        if self.len() + samples.len() > capacity {
            return false;
        }
        for (n, sample) in samples.iter().enumerate() {
            let slot = &self.samples[(written + n) % capacity];
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
        self.written
            .store(written + samples.len(), Ordering::Release);
        true
    }

    /// The writer's side: the reader drops everything written so far.
    pub fn discard(&self) {
        let written = self.written.load(Ordering::Relaxed);
        self.skip.store(written, Ordering::Release);
    }

    /// The reader's side: everything written so far, into `out`.
    pub fn pop(&self, out: &mut Vec<f32>) {
        let capacity = self.samples.len();
        let read = self.start();
        let written = self.written.load(Ordering::Acquire);
        out.clear();
        let slots = (read..written).map(|n| &self.samples[n % capacity]);
        out.extend(slots.map(|s| f32::from_bits(s.load(Ordering::Relaxed))));
        self.read.store(written, Ordering::Release);
    }

    /// The reader's side, without allocating: the oldest samples into the
    /// start of `out`. Returns how many there were.
    pub fn pop_into(&self, out: &mut [f32]) -> usize {
        let capacity = self.samples.len();
        let read = self.start();
        let written = self.written.load(Ordering::Acquire);
        let count = (written - read.min(written)).min(out.len());
        for (n, out) in out[..count].iter_mut().enumerate() {
            *out = f32::from_bits(self.samples[(read + n) % capacity].load(Ordering::Relaxed));
        }
        self.read.store(read + count, Ordering::Release);
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every sample through in order across the wrap, nothing when full, and
    /// nothing written before a discard.
    #[test]
    fn samples_pass_in_order_and_a_discard_drops_them() {
        let ring = Ring::new(8);
        let mut out = [0.0; 8];
        assert!(ring.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]));
        assert_eq!(ring.pop_into(&mut out[..4]), 4);
        assert_eq!(out[..4], [1.0, 2.0, 3.0, 4.0]);
        assert!(ring.push(&[7.0, 8.0, 9.0, 10.0, 11.0, 12.0]));
        assert!(!ring.push(&[13.0]), "full");
        assert_eq!(ring.len(), 8);
        let mut all = Vec::new();
        ring.pop(&mut all);
        assert_eq!(all, [5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0]);
        assert!(ring.push(&[13.0, 14.0]));
        ring.discard();
        assert!(ring.is_empty());
        assert!(ring.push(&[15.0]));
        assert_eq!(ring.pop_into(&mut out), 1);
        assert_eq!(out[0], 15.0);
    }
}

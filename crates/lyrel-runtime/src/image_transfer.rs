use std::sync::atomic::Ordering;

use anyhow::{Context, Result, ensure};
use lyrel_transport::Mux;
use lyrel_vt::ImagePixels;
use lyrel_wire::push::{BULK, BULK_WINDOW, FRAGMENT_BYTES, ImageHeader};

use crate::Runtime;

const IMAGE_BUDGET: usize = 16 * 1024 * 1024;

pub(crate) struct Download<'a> {
    runtime: &'a Runtime,
    image: ImagePixels,
    sent: usize,
    received: usize,
}

impl<'a> Download<'a> {
    pub(crate) fn new(runtime: &'a Runtime, image: ImagePixels) -> Result<Self> {
        let len = image.pixels().len();
        runtime
            .image_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current.checked_add(len).filter(|sum| *sum <= IMAGE_BUDGET)
            })
            .ok()
            .context("Runtime image transfer budget exhausted")?;
        Ok(Self {
            runtime,
            image,
            sent: 0,
            received: 0,
        })
    }

    pub(crate) fn header(&self) -> ImageHeader {
        ImageHeader {
            width: self.image.width(),
            height: self.image.height(),
            channels: self.image.channels(),
            bytes: self.image.pixels().len(),
        }
    }

    pub(crate) fn acknowledge(&mut self, received: usize) -> Result<bool> {
        ensure!(
            received > self.received && received <= self.sent,
            "invalid image delivery credit"
        );
        self.received = received;
        Ok(received == self.image.pixels().len())
    }

    pub(crate) fn queue(&mut self, wire: &mut Mux) -> Result<bool> {
        let end = (self.sent + FRAGMENT_BYTES)
            .min(self.image.pixels().len())
            .min(self.received + BULK_WINDOW);
        if end == self.sent {
            return Ok(false);
        }
        wire.queue_bytes(BULK, &self.image.pixels()[self.sent..end])?;
        self.sent = end;
        Ok(true)
    }
}

impl Drop for Download<'_> {
    fn drop(&mut self) {
        self.runtime
            .image_bytes
            .fetch_sub(self.image.pixels().len(), Ordering::AcqRel);
    }
}

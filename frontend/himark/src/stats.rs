// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use gfx::{Canvas, Font, Paint, Rect};

const FPS_WINDOW: Duration = Duration::from_millis(500);
const RENDER_WINDOW: usize = 100;

pub struct Stats {
    /// Widget trees built since boot — the one-tree-per-frame probe.
    frames_built: u64,
    font: Font,
    fps_window_started: Instant,
    fps_frames: u32,
    fps: f32,
    render_samples: [u64; RENDER_WINDOW],
    render_sample_index: usize,
    latency_ns: Arc<AtomicU64>,
    latency_event_started_at: Option<f64>,

    reconcile_streak: u32,
}

impl Stats {
    pub(crate) fn new(font: Font) -> Self {
        Self {
            frames_built: 0,
            font,
            fps_window_started: Instant::now(),
            fps_frames: 0,
            fps: 0.0,
            render_samples: [0; RENDER_WINDOW],
            render_sample_index: 0,
            latency_ns: Arc::new(AtomicU64::new(0)),
            latency_event_started_at: None,
            reconcile_streak: 0,
        }
    }

    pub(crate) fn set_font(&mut self, font: Font) {
        self.font = font;
    }

    pub fn latency_ns(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.latency_ns)
    }

    pub fn latency_event_start(&self) -> Option<f64> {
        self.latency_event_started_at
    }

    pub fn clear_latency_event_start(&mut self) {
        self.latency_event_started_at = None;
    }

    pub fn frames_built(&self) -> u64 {
        self.frames_built
    }

    pub(crate) fn count_frame_built(&mut self) {
        self.frames_built += 1;
    }

    pub(crate) fn mark_latency_event_start(&mut self, event_started_at: f64) {
        self.latency_event_started_at = Some(event_started_at);
    }

    pub fn begin_frame(&mut self) {
        self.fps_frames += 1;
        let elapsed = self.fps_window_started.elapsed();
        if elapsed >= FPS_WINDOW {
            self.fps = self.fps_frames as f32 / elapsed.as_secs_f32();
            self.fps_frames = 0;
            self.fps_window_started = Instant::now();
        }
    }

    pub fn record_reconcile(&mut self, reconciled: bool) {
        self.reconcile_streak = if reconciled {
            self.reconcile_streak + 1
        } else {
            0
        };
        if self.reconcile_streak == 240 {
            eprintln!(
                "[himark] the paint reconcile has not settled for 240 frames — \
                 two views are likely fighting over one entity's geometry"
            );
        }
    }

    pub fn record_render_sample(&mut self, duration: Duration) {
        self.render_samples[self.render_sample_index] =
            duration.as_nanos().min(u64::MAX as u128) as u64;
        self.render_sample_index = (self.render_sample_index + 1) % RENDER_WINDOW;
    }

    /// The HUD overlay, painted straight onto the frame AFTER the
    /// widget tree: its numbers change every frame without a command,
    /// so it must never live inside a store-derived (cacheable) tree.
    pub fn paint(
        &self,
        canvas: &Canvas<'_>,
        grid: gfx::Grid,
        rect: Rect,
        chrome: &crate::stats_chrome::StatsChrome,
    ) {
        let latency_ns = self.latency_ns.load(Ordering::Relaxed);
        let latency = match latency_ns {
            0 => "--.- ms".to_string(),
            ns => format!("{:.1} ms", ns as f32 / 1_000_000.0),
        };
        let fps = match self.fps > 0.0 {
            true => format!("{:.0} fps", self.fps),
            false => "-- fps".to_string(),
        };
        let render_ns = self.render_samples.iter().copied().max().unwrap_or(0);
        let render = match render_ns {
            0 => "draw --.- ms".to_string(),
            ns => format!("draw {:.1} ms", ns as f32 / 1_000_000.0),
        };

        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(chrome.background.0);
        let left = rect.right - chrome.right_margin - chrome.width;
        canvas.draw_round_rect(
            grid.rect(Rect::from_xywh(
                left,
                chrome.top,
                chrome.width,
                chrome.height,
            )),
            grid.length(chrome.radius),
            grid.length(chrome.radius),
            &paint,
        );

        paint.set_color(chrome.text.0);
        let baseline = chrome.top + chrome.first_baseline;
        canvas.draw_str(
            &fps,
            grid.point(gfx::Point::new(left + chrome.pad_x, baseline)),
            &self.font.px(grid.density),
            &paint,
        );
        canvas.draw_str(
            &latency,
            grid.point(gfx::Point::new(
                left + chrome.pad_x,
                baseline + chrome.line_height,
            )),
            &self.font.px(grid.density),
            &paint,
        );
        canvas.draw_str(
            &render,
            grid.point(gfx::Point::new(
                left + chrome.pad_x,
                baseline + chrome.line_height * 2.0,
            )),
            &self.font.px(grid.density),
            &paint,
        );
    }
}

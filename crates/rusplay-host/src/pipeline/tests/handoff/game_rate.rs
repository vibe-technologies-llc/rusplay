use std::{
    collections::VecDeque,
    os::fd::{AsFd, FromRawFd},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
};

use ash::{khr, vk};
use parking_lot::Mutex;
use rusplay_gamecap::attach_write_fence;
use wgpu::hal::api::Vulkan;

use super::*;

const RESOLUTION: Resolution = Resolution::new(2560, 1440);
const FRAME_WORK: Duration = Duration::from_millis(14);
const FRAMES_AHEAD: usize = 2;
const RATE_WINDOW: Duration = Duration::from_secs(6);
const LOAD_SHADER: &str = "
@group(0) @binding(0) var<storage, read_write> cells: array<f32>;
override rounds: u32;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
    var value = cells[id.x];
    for (var round = 0u; round < rounds; round++) {
        value = sin(value) + cos(value * 1.7);
    }
    cells[id.x] = value;
}";
const LOAD_CELLS: u32 = 1 << 20;
const CALIBRATION_ROUNDS: u32 = 200;

struct Arrival {
    frame: Frame,
    at: Instant,
}

struct GameGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    raw: ash::Device,
    semaphore_fd: khr::external_semaphore_fd::Device,
    cells: wgpu::Buffer,
}

impl GameGpu {
    fn open() -> Option<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..wgpu::RequestAdapterOptions::default()
        }))
        .ok()?;
        let (device, queue) = pollster::block_on(rusplay_scale::request_fence_wait_device(
            &adapter,
            "rusplay-test-game",
        ))
        .ok()?;

        let (raw, semaphore_fd) = {
            let hal = unsafe { device.as_hal::<Vulkan>() }?;
            let raw = hal.raw_device().clone();
            let instance = hal.shared_instance().raw_instance();

            let semaphore_fd = khr::external_semaphore_fd::Device::new(instance, &raw);

            (raw, semaphore_fd)
        };
        let cells = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(LOAD_CELLS) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        Some(Self {
            device,
            queue,
            raw,
            semaphore_fd,
            cells,
        })
    }

    fn load(&self, rounds: u32) -> (wgpu::ComputePipeline, wgpu::BindGroup) {
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(LOAD_SHADER.into()),
            });
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: None,
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("rounds", f64::from(rounds))],
                    ..wgpu::PipelineCompilationOptions::default()
                },
                cache: None,
            });
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.cells.as_entire_binding(),
            }],
        });

        (pipeline, bindings)
    }

    fn submit(
        &self,
        (pipeline, bindings): &(wgpu::ComputePipeline, wgpu::BindGroup),
    ) -> wgpu::SubmissionIndex {
        let mut commands = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

        {
            let mut pass = commands.begin_compute_pass(&wgpu::ComputePassDescriptor::default());

            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bindings, &[]);
            pass.dispatch_workgroups(LOAD_CELLS / 64, 1, 1);
        }

        self.queue.submit([commands.finish()]).unwrap()
    }

    fn wait(&self, submission: wgpu::SubmissionIndex) {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })
            .unwrap();
    }

    fn rounds_for(&self, work: Duration) -> u32 {
        let load = self.load(CALIBRATION_ROUNDS);

        let mut times: Vec<Duration> = (0..30)
            .map(|_| {
                let started = Instant::now();

                self.wait(self.submit(&load));
                started.elapsed()
            })
            .collect();

        let per_round = median(&mut times) / CALIBRATION_ROUNDS;

        u32::try_from(work.as_nanos() / per_round.as_nanos()).unwrap()
    }

    fn render_into(
        &self,
        load: &(wgpu::ComputePipeline, wgpu::BindGroup),
        dmabuf: &OwnedFd,
    ) -> (wgpu::SubmissionIndex, vk::Semaphore) {
        let sync_fd = vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD;
        let mut export = vk::ExportSemaphoreCreateInfo::default().handle_types(sync_fd);

        let info = vk::SemaphoreCreateInfo::default().push_next(&mut export);
        let semaphore = unsafe { self.raw.create_semaphore(&info, None) }.unwrap();

        unsafe { self.queue.as_hal::<Vulkan>() }
            .unwrap()
            .add_signal_semaphore(semaphore, None);

        let submission = self.submit(load);
        let request = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(semaphore)
            .handle_type(sync_fd);
        let fence = unsafe { self.semaphore_fd.get_semaphore_fd(&request) }.unwrap();

        if fence >= 0 {
            let fence = unsafe { OwnedFd::from_raw_fd(fence) };

            attach_write_fence(dmabuf.as_fd(), fence.as_fd()).unwrap();
        }

        (submission, semaphore)
    }
}

fn play(
    game: &GameGpu,
    rounds: u32,
    sources: &[OwnedFd],
    latest: &Mutex<Option<Arrival>>,
    presented: &AtomicU32,
    stop: &AtomicBool,
) {
    let load = game.load(rounds);
    let mut ahead = VecDeque::new();
    let mut index = 0;

    while !stop.load(Ordering::Acquire) {
        let source = &sources[index as usize % sources.len()];

        ahead.push_back(game.render_into(&load, source));
        *latest.lock() = Some(Arrival {
            frame: lent(source, RESOLUTION, index),
            at: Instant::now(),
        });
        presented.fetch_add(1, Ordering::AcqRel);
        index += 1;

        if ahead.len() > FRAMES_AHEAD {
            let (submission, semaphore) = ahead.pop_front().unwrap();

            game.wait(submission);
            unsafe { game.raw.destroy_semaphore(semaphore, None) };
        }
    }

    for (submission, semaphore) in ahead {
        game.wait(submission);
        unsafe { game.raw.destroy_semaphore(semaphore, None) };
    }
}

fn stream(
    pipeline: &mut GpuPipeline,
    latest: &Mutex<Option<Arrival>>,
    overlap: bool,
) -> Vec<Duration> {
    let started = Instant::now();
    let mut begun = VecDeque::new();
    let mut latencies = Vec::new();

    while started.elapsed() < RATE_WINDOW {
        let arrival = if begun.is_empty() || pipeline.accepts_more() {
            latest.lock().take()
        } else {
            None
        };

        if let Some(Arrival { frame, at }) = arrival {
            if overlap && pipeline.begin(&frame).unwrap() {
                begun.push_back(at);
            } else {
                pipeline.encode(&frame, false).unwrap();
                latencies.push(at.elapsed());
            }
        }

        if begun.is_empty() {
            thread::sleep(Duration::from_micros(200));
            continue;
        }

        match pipeline.finish(false, Duration::from_micros(500)).unwrap() {
            Finished::Pending => {}
            Finished::Superseded => drop(begun.pop_front()),
            Finished::Encoded(_) => latencies.push(begun.pop_front().unwrap().elapsed()),
        }
    }

    latencies
}

#[test]
#[ignore = "measures the encoded frame rate of a game that keeps the GPU busy"]
fn game_frame_rates_with_and_without_overlapping_conversions() {
    let config = vaapi_config(Codec::Hevc, BitDepth::Ten, true);

    if !supported(&config) {
        return;
    }

    let Some(game) = GameGpu::open() else {
        return;
    };
    let rounds = game.rounds_for(FRAME_WORK);
    let game = Arc::new(game);
    let sources: Arc<Vec<OwnedFd>> = Arc::new(
        (0..u32::from(GAME_SLOTS))
            .filter_map(|index| dmabuf_source(RESOLUTION, index))
            .collect(),
    );

    for overlap in [false, true, false, true] {
        let Some(mut pipeline) = dmabuf_pipeline(config.clone()) else {
            return;
        };

        pipeline
            .encode(&lent(&sources[0], RESOLUTION, 0), true)
            .unwrap();

        let latest = Arc::new(Mutex::new(None));
        let presented = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let player = thread::spawn({
            let (game, sources) = (Arc::clone(&game), Arc::clone(&sources));
            let (latest, presented) = (Arc::clone(&latest), Arc::clone(&presented));
            let stop = Arc::clone(&stop);

            move || play(&game, rounds, &sources, &latest, &presented, &stop)
        });
        let mut latencies = stream(&mut pipeline, &latest, overlap);
        let presented = presented.load(Ordering::Acquire);

        stop.store(true, Ordering::Release);
        player.join().unwrap();

        println!(
            "overlap {overlap}: {} of {presented} frames encoded in {RATE_WINDOW:?}, median {:.1} ms from present to encoded",
            latencies.len(),
            median(&mut latencies).as_secs_f64() * 1000.0,
        );
    }
}

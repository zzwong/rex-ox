// Modified by the rex-ox project; see patches/README.md.

use super::PipelineKind::{self, *};

#[derive(Clone, Copy)]
pub(super) enum RendererCreation {
    OnScreen,
    #[cfg(not(target_family = "wasm"))]
    AdditionalWindow,
    Rebuild,
    #[cfg(not(target_family = "wasm"))]
    Recovery,
    #[cfg(all(
        not(target_family = "wasm"),
        any(test, feature = "bench-support", feature = "test-support")
    ))]
    Headless,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PipelineBuild {
    Serial,
    #[cfg(target_os = "linux")]
    Concurrent,
}

impl PipelineBuild {
    pub(super) fn for_renderer(creation: RendererCreation, adapter: &wgpu::AdapterInfo) -> Self {
        #[cfg(target_os = "linux")]
        {
            use std::sync::atomic::AtomicBool;

            static STARTUP_CLAIMED: AtomicBool = AtomicBool::new(false);
            linux::startup_build(&STARTUP_CLAIMED, creation, true, adapter, || {
                std::thread::available_parallelism().ok().map(Into::into)
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (creation, adapter);
            Self::Serial
        }
    }
}

pub(super) struct RequiredPipelines<T> {
    pub(super) quads: T,
    pub(super) opaque_quads: T,
    pub(super) shadows: T,
    pub(super) path_tiles: T,
    pub(super) mono_sprites: T,
}

impl<T> RequiredPipelines<T> {
    pub(super) fn serial(create: impl Fn(PipelineKind) -> T) -> Self {
        Self {
            quads: create(Quads),
            opaque_quads: create(OpaqueQuads),
            shadows: create(Shadows),
            path_tiles: create(PathTiles),
            mono_sprites: create(MonoSprites),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn concurrent(create: impl Fn(PipelineKind) -> T + Sync) -> Self
    where
        T: Send,
    {
        linux::build_concurrently(create, |_| Ok(std::thread::Builder::new()))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::{
        io,
        sync::atomic::{AtomicBool, Ordering::Relaxed},
        thread,
    };

    pub(super) fn startup_build(
        claimed: &AtomicBool,
        creation: RendererCreation,
        is_linux: bool,
        adapter: &wgpu::AdapterInfo,
        cpus: impl FnOnce() -> Option<usize>,
    ) -> PipelineBuild {
        // The slot grants permission to spawn; it publishes no renderer state.
        if matches!(creation, RendererCreation::OnScreen)
            && !claimed.load(Relaxed)
            && eligible(is_linux, adapter, cpus)
            && !claimed.swap(true, Relaxed)
        {
            PipelineBuild::Concurrent
        } else {
            PipelineBuild::Serial
        }
    }

    fn eligible(
        is_linux: bool,
        adapter: &wgpu::AdapterInfo,
        cpus: impl FnOnce() -> Option<usize>,
    ) -> bool {
        is_linux
            && adapter.backend == wgpu::Backend::Vulkan
            && adapter.vendor == 0x1002
            && matches!(
                adapter.device_type,
                wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::DiscreteGpu
            )
            && adapter.driver.eq_ignore_ascii_case("radv")
            && cpus().is_some_and(|count| count >= 4)
    }

    pub(super) fn build_concurrently<T: Send>(
        create: impl Fn(PipelineKind) -> T + Sync,
        thread_builder: impl Fn(PipelineKind) -> io::Result<thread::Builder>,
    ) -> RequiredPipelines<T> {
        thread::scope(|scope| {
            let build_quads = || create(Quads);
            let build_path_and_mono = || (create(PathTiles), create(MonoSprites));
            let quads_lane =
                thread_builder(Quads).and_then(|builder| builder.spawn_scoped(scope, build_quads));
            let path_lane = thread_builder(PathTiles)
                .and_then(|builder| builder.spawn_scoped(scope, build_path_and_mono));

            let shadows = create(Shadows);
            let opaque_quads = create(OpaqueQuads);
            let quads = finish_lane(quads_lane, build_quads);
            let (path_tiles, mono_sprites) = finish_lane(path_lane, build_path_and_mono);
            RequiredPipelines {
                quads,
                opaque_quads,
                shadows,
                path_tiles,
                mono_sprites,
            }
        })
    }

    fn finish_lane<T>(
        lane: io::Result<thread::ScopedJoinHandle<'_, T>>,
        build: impl FnOnce() -> T,
    ) -> T {
        match lane {
            Ok(helper) => helper
                .join()
                .unwrap_or_else(|error| std::panic::resume_unwind(error)),
            // A spawn error means the closure never ran. A panic after spawn is not a retry.
            Err(_) => build(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::Mutex;
        use wgpu::{Backend, DeviceType};

        fn radv(device_type: DeviceType) -> wgpu::AdapterInfo {
            wgpu::AdapterInfo {
                vendor: 0x1002,
                driver: "radv".into(),
                ..wgpu::AdapterInfo::new(device_type, Backend::Vulkan)
            }
        }

        #[test]
        fn only_a_qualifying_on_screen_creation_can_claim_the_slot() {
            let slot = AtomicBool::new(false);
            let radv = radv(DeviceType::IntegratedGpu);
            let select = |creation, linux, adapter: &wgpu::AdapterInfo, cpus| {
                startup_build(&slot, creation, linux, adapter, || cpus)
            };
            let on_screen = RendererCreation::OnScreen;
            for (linux, adapter, cpus) in [
                (false, radv.clone(), Some(4)),
                (true, radv.clone(), None),
                (true, radv.clone(), Some(3)),
                (
                    true,
                    wgpu::AdapterInfo {
                        backend: Backend::Gl,
                        ..radv.clone()
                    },
                    Some(8),
                ),
                (
                    true,
                    wgpu::AdapterInfo {
                        vendor: 0,
                        ..radv.clone()
                    },
                    Some(8),
                ),
                (
                    true,
                    wgpu::AdapterInfo {
                        device_type: DeviceType::VirtualGpu,
                        ..radv.clone()
                    },
                    Some(8),
                ),
                (
                    true,
                    wgpu::AdapterInfo {
                        driver: "?".into(),
                        ..radv.clone()
                    },
                    Some(8),
                ),
                (
                    true,
                    wgpu::AdapterInfo {
                        driver: "AMD proprietary".into(),
                        ..radv.clone()
                    },
                    Some(8),
                ),
                (
                    true,
                    wgpu::AdapterInfo {
                        driver: "llvmpipe".into(),
                        ..wgpu::AdapterInfo::new(DeviceType::Cpu, Backend::Vulkan)
                    },
                    Some(8),
                ),
            ] {
                assert_eq!(
                    select(on_screen, linux, &adapter, cpus),
                    PipelineBuild::Serial
                );
                assert!(!slot.load(Relaxed));
            }
            for creation in [
                RendererCreation::AdditionalWindow,
                RendererCreation::Headless,
                RendererCreation::Rebuild,
                RendererCreation::Recovery,
            ] {
                assert_eq!(
                    select(creation, true, &radv, Some(4)),
                    PipelineBuild::Serial
                );
                assert!(!slot.load(Relaxed));
            }
            assert_eq!(
                select(on_screen, true, &radv, Some(4)),
                PipelineBuild::Concurrent
            );
            assert_eq!(
                select(on_screen, true, &radv, Some(4)),
                PipelineBuild::Serial
            );
        }

        #[test]
        fn discrete_radv_also_qualifies() {
            assert_eq!(
                startup_build(
                    &AtomicBool::new(false),
                    RendererCreation::OnScreen,
                    true,
                    &radv(DeviceType::DiscreteGpu),
                    || Some(8)
                ),
                PipelineBuild::Concurrent,
            );
        }

        #[test]
        fn required_pipelines_build_once_on_their_assigned_lanes_even_if_spawning_fails() {
            for (spawn_quads, spawn_paths) in
                [(true, true), (false, true), (true, false), (false, false)]
            {
                let caller = thread::current().id();
                let builds = Mutex::new(Vec::new());
                let pipelines = build_concurrently(
                    |kind| {
                        let id = thread::current().id();
                        builds.lock().unwrap().push(kind);
                        (kind, id)
                    },
                    |kind| {
                        if (kind == Quads && spawn_quads) || (kind == PathTiles && spawn_paths) {
                            Ok(thread::Builder::new())
                        } else {
                            Err(io::ErrorKind::WouldBlock.into())
                        }
                    },
                );
                let builds = builds.into_inner().unwrap();
                assert_eq!(builds.len(), 5);
                for (expected, (kind, _)) in [
                    (Quads, pipelines.quads),
                    (OpaqueQuads, pipelines.opaque_quads),
                    (Shadows, pipelines.shadows),
                    (PathTiles, pipelines.path_tiles),
                    (MonoSprites, pipelines.mono_sprites),
                ] {
                    assert_eq!(kind, expected);
                    assert_eq!(builds.iter().filter(|&&built| built == expected).count(), 1);
                }
                assert_eq!(pipelines.shadows.1, caller);
                assert_eq!(pipelines.opaque_quads.1, caller);
                assert_eq!(pipelines.path_tiles.1, pipelines.mono_sprites.1);
                assert_eq!(pipelines.path_tiles.1 != caller, spawn_paths);
                assert_eq!(pipelines.quads.1 != caller, spawn_quads);
                if spawn_quads && spawn_paths {
                    assert_ne!(pipelines.quads.1, pipelines.path_tiles.1);
                }
            }
        }

        #[test]
        #[should_panic(expected = "pipeline creation failed")]
        fn a_started_helper_failure_is_not_retried() {
            let caller = thread::current().id();
            build_concurrently(
                |kind| {
                    if kind == Quads {
                        assert_ne!(thread::current().id(), caller, "retried on caller");
                        panic!("pipeline creation failed");
                    }
                },
                |_| Ok(thread::Builder::new()),
            );
        }
    }
}

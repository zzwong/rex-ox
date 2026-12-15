use super::*;
use std::{sync::mpsc, time::Duration};
use wgpu::util::DeviceExt;

#[test]
fn srgb_transfer_matches_previous_values() -> anyhow::Result<()> {
    let (context, _) = WgpuContext::new_headless()?;
    let device = &context.device;
    let queue = &context.queue;

    let mut samples: Vec<f32> = (0..=255).map(|i| i as f32 / 255.0).collect();
    for edge in [0.04045_f32, 0.0031308] {
        samples.extend([edge.next_down(), edge, edge.next_up()]);
    }
    samples.extend([-0.01, 1.5]);
    let size = (samples.len() * size_of::<[f32; 8]>()) as u64;
    let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("sRGB samples"),
        contents: bytemuck::cast_slice(&samples),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sRGB results"),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sRGB readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let compute = r#"
        struct TransferResult { decoded: vec4<f32>, encoded: vec4<f32> }
        @group(0) @binding(2) var<storage, read> samples: array<f32>;
        @group(0) @binding(3) var<storage, read_write> results: array<TransferResult>;

        @compute @workgroup_size(1)
        fn test_transfer(@builtin(global_invocation_id) invocation: vec3<u32>) {
            let i = invocation.x;
            let x = samples[i];
            let rgb = vec3<f32>(x, samples[(i + 1) % arrayLength(&samples)], 0.5);
            results[i] = TransferResult(vec4<f32>(srgb_to_linear(rgb), srgb_to_linear_component(x)),
                                        vec4<f32>(linear_to_srgb(rgb), 0.0));
        }
    "#;
    // Use the functions compiled into the renderer, not a second WGSL implementation.
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("sRGB transfer test"),
        source: wgpu::ShaderSource::Wgsl(format!("{STORAGE_BUFFER_SHADERS}\n{compute}").into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("test_transfer"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 2, resource: input.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: output.as_entire_binding() },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bindings, &[]);
        pass.dispatch_workgroups(samples.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    let submission = queue.submit([encoder.finish()]).ok_or_else(|| anyhow::anyhow!("sRGB test submission did not start"))?;
    let (send, receive) = mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        let _ = send.send(result);
    });
    let timeout = Duration::from_secs(10);
    device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: Some(timeout) })?;
    receive.recv_timeout(timeout)??;
    let mapped = readback.slice(..).get_mapped_range()?;
    let results: &[[f32; 8]] = bytemuck::cast_slice(&mapped);

    // The baseline used the nonlinear equation at equality in both directions.
    let decoded = |x: f32| if x < 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
    let encoded = |x: f32| if x < 0.0031308 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
    assert_eq!(results.len(), samples.len());
    for (i, (&x, actual)) in samples.iter().zip(results).enumerate() {
        let y = samples[(i + 1) % samples.len()];
        let expected = [decoded(x), decoded(y), decoded(0.5), decoded(x), encoded(x), encoded(y), encoded(0.5), 0.0];
        for (&actual, expected) in actual.iter().zip(expected) {
            assert!((actual - expected).abs() <= 2e-6, "sample {i} ({x}): {actual} != {expected}");
        }
    }
    Ok(())
}

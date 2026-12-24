//! Pipelines the driver refuses, or a worker is still building (skipped without an adapter).

use photocraft_color::{Color, ColorMode, SampleType};
use photocraft_doc::{Document, Layer, Size};

use super::*;

const TOL: f32 = 2.0 / 255.0;

fn gpu() -> Option<(wgpu::Device, wgpu::Queue, Compositor)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    let comp = Compositor::try_new_with_format(&device, Compositor::preferred_acc_format(&adapter)).ok()?;
    Some((device, queue, comp))
}

/// Four plain layers in a row on a background: one [`Kernel::Layers`] pass.
fn page() -> Document {
    let mut d = Document::with_background("page", Size::new(96, 64), ColorMode::Rgb, SampleType::U8, Color::WHITE);
    let fmt = d.pixel_format();
    for i in 0..4u8 {
        let mut l = Layer::raster(format!("l{i}"), fmt);
        let r = Rect::new(8 * i32::from(i), 4, 40 + 8 * i32::from(i), 60);
        let px = [0.2 * f32::from(i), 0.5, 1.0 - 0.2 * f32::from(i), 0.6];
        l.surface_mut().unwrap().write_region(r, &px.repeat((r.width() * r.height()) as usize));
        d.layers.push(l);
    }
    d
}

fn assert_like_the_cpu(d: &Document, out: &[[f32; 4]]) {
    let cpu = photocraft_compose::render(d, d.bounds());
    let worst = cpu.px.iter().zip(out).flat_map(|(a, b)| (0..4).map(move |c| (a[c] - b[c]).abs())).fold(0.0, f32::max);
    assert!(worst <= TOL, "{worst} off the CPU compositor");
}

fn set(c: &Compositor, k: Kernel, p: Pipeline) {
    c.kit.lock().by_key.insert((k, c.acc_format), p);
}

/// D3D12's compiler refused `fs_layers` for two months, and every edit asked it again (0.3 to 2 s
/// each, up to 2536 in one session) before drawing the page on the CPU.
#[test]
fn a_refused_layers_pass_leaves_the_page_on_the_gpu_and_is_not_asked_for_again() {
    let Some((device, queue, mut comp)) = gpu() else { return };
    let d = page();
    assert!(plan(&d).unwrap().passes.iter().any(|p| p.kernel == Kernel::Layers), "the page doesn't use the pass");
    set(&comp, Kernel::Layers, Pipeline::Refused("refused".into()));
    let out = render_to_vec(&mut comp, &device, &queue, &d, d.bounds()).unwrap();
    assert_like_the_cpu(&d, &out);
    assert!(matches!(comp.kit.state((Kernel::Layers, comp.acc_format)), Some(Pipeline::Refused(_))), "built again");
}

#[test]
fn a_pipeline_the_driver_refuses_is_tried_once() {
    let Some((device, _, _)) = gpu() else { return };
    // No kernel can draw to a depth format.
    let comp = Compositor::try_new_lazy(&device, wgpu::TextureFormat::Depth32Float).unwrap();
    let key = (Kernel::Blend, comp.acc_format);
    let first = comp.kit.pipeline(&device, key.0, key.1).unwrap_err();
    assert!(matches!(comp.kit.state(key), Some(Pipeline::Refused(_))));
    set(&comp, Kernel::Blend, Pipeline::Refused("remembered".into()));
    assert_eq!(comp.kit.pipeline(&device, key.0, key.1).unwrap_err().0, "remembered", "asked the driver again after: {first}");
}

#[test]
fn a_render_waits_for_the_worker_instead_of_building_on_its_own_thread() {
    let Some((device, queue, mut comp)) = gpu() else { return };
    let mut d = page();
    let ahead = comp.prebuild();
    let built = comp.pipelines_built();
    // Merging layers is only faster: the page draws without it.
    let out = render_to_vec(&mut comp, &device, &queue, &d, d.bounds()).unwrap();
    assert_like_the_cpu(&d, &out);
    // A mask pass isn't: the caller draws on the CPU until the worker has built it, first.
    let mut g = Layer::group("g", std::mem::take(&mut d.layers));
    let mut m = photocraft_doc::LayerMask::reveal_all();
    m.surface.write_region(Rect::new(0, 0, 40, 40), &[0.25; 1600]);
    g.mask = Some(m);
    g.opacity = 0.5;
    d.layers.push(g);
    assert_eq!(render_to_vec(&mut comp, &device, &queue, &d, d.bounds()).unwrap_err().0, PIPELINES_AHEAD);
    assert_eq!(comp.pipelines_built(), built, "a render built one");
    let next = ahead.next().unwrap();
    assert!(plan(&d).unwrap().passes.iter().any(|p| p.kernel == next.0), "{next:?} isn't one the page waits for");
    assert_eq!(ahead.run(&device), comp.pipelines_built());
    let out = render_to_vec(&mut comp, &device, &queue, &d, d.bounds()).unwrap();
    assert_like_the_cpu(&d, &out);
}

/// An integrated GPU gives the layers' copies back while the CPU draws.
#[test]
fn released_layer_pages_come_back_with_the_same_pixels() {
    let Some((device, queue, mut comp)) = gpu() else { return };
    let d = page();
    // Without the reused lower stack the second render needs every page again.
    comp.set_composite_cache_budget(0);
    render_to_vec(&mut comp, &device, &queue, &d, d.bounds()).unwrap();
    let held = comp.resident_bytes();
    assert!(held > 0);
    comp.release_pages();
    assert_eq!(comp.resident_bytes(), 0);
    let out = render_to_vec(&mut comp, &device, &queue, &d, d.bounds()).unwrap();
    assert_like_the_cpu(&d, &out);
    assert_eq!(comp.resident_bytes(), held);
}

#[test]
fn a_worker_that_stops_leaves_its_pipelines_to_the_renders() {
    let Some((device, queue, mut comp)) = gpu() else { return };
    drop(comp.prebuild());
    let d = page();
    let out = render_to_vec(&mut comp, &device, &queue, &d, d.bounds()).unwrap();
    assert_like_the_cpu(&d, &out);
}

//! Uploading meshes to the GPU: the offscreen target, the per-mesh buffers and the highlight index buffer.
use super::scene::*;
use super::*;
use surfacecraft_geom::Point3;
use wgpu::util::DeviceExt;

/// Largest offscreen viewport we will allocate, whatever layout/DPI asks
/// for. A phone reported a 24492 px wide viewport (layout points times a
/// bogus pixels-per-point), past the Adreno 8192 texture limit, and wgpu
/// validation panicked. Scale down preserving aspect instead: the blit
/// stretches it back over the rect, so rendering survives a bad size.
fn clamped_target_size(size: [u32; 2], max_dimension: u32) -> [u32; 2] {
    const MAX_PIXELS: f64 = 8_388_608.0; // 8 Mpx: colour+depth stays ~64 MiB
    let w = f64::from(size[0].max(1));
    let h = f64::from(size[1].max(1));
    let max_dimension = f64::from(max_dimension.max(1));
    let scale = (max_dimension / w.max(h)).min((MAX_PIXELS / (w * h)).sqrt()).min(1.0);
    [
        ((w * scale).floor() as u32).clamp(1, max_dimension as u32),
        ((h * scale).floor() as u32).clamp(1, max_dimension as u32),
    ]
}

impl Renderer {
    pub(super) fn ensure_target(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        let size = clamped_target_size(size, device.limits().max_texture_dimension_2d);
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let extent = wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 };
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport colour"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let color_view = color.create_view(&Default::default());
        let depth_view = depth.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&color_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.target = Some(Target { size, color, color_view, depth_view, bind });
    }

    pub(super) fn upload(
        device: &wgpu::Device,
        model_layout: &wgpu::BindGroupLayout,
        item: &DrawItem,
        origin: &Point3,
    ) -> GpuMesh {
        let m = &item.mesh;
        let normals = m.vertex_normals();
        let verts: Vec<Geo> = m
            .positions
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let q = p - origin.coords;
                let n = normals.get(i).copied().unwrap_or_default();
                Geo { pos: [q.x as f32, q.y as f32, q.z as f32], normal: [n.x as f32, n.y as f32, n.z as f32] }
            })
            .collect();
        drop(normals);
        let indices: Vec<u32> = m.triangles.iter().flatten().copied().collect();
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh vb"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let cb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh colours"),
            contents: bytemuck::cast_slice(&colors_of(item)),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh ib"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let model_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh model"),
            contents: bytemuck::bytes_of(&object_uniform(&identity_rows(), origin, origin, back_of(item))),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let model_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh model"),
            layout: model_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: model_buf.as_entire_binding() }],
        });
        GpuMesh {
            model_buf,
            model_bind,
            vb,
            cb,
            ib,
            count: indices.len() as u32,
            vertices: verts.len(),
            origin: *origin,
            color_state: color_state(&item.color, item.colors.is_some(), item.colors_key),
            hl_ids: Vec::new(),
            hl_ib: None,
            hl_count: 0,
            used: true,
        }
    }

    /// Index buffer of the highlighted triangles (indices into the mesh's own vertices).
    pub(super) fn upload_highlight(device: &wgpu::Device, g: &mut GpuMesh, item: &DrawItem) {
        let ids: &[u32] = item.highlight.as_ref().map_or(&[], |h| h.as_slice());
        if g.hl_ids == ids {
            return;
        }
        g.hl_ids = ids.to_vec();
        let indices: Vec<u32> =
            ids.iter().filter_map(|&t| item.mesh.triangles.get(t as usize)).flatten().copied().collect();
        g.hl_count = indices.len() as u32;
        g.hl_ib = (!indices.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("highlight ib"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::clamped_target_size;

    #[test]
    fn oversized_viewport_is_clamped_preserving_aspect() {
        // The Honor crash: 24492 px wide against an 8192 texture limit.
        let size = clamped_target_size([24492, 11000], 8192);
        assert!(size[0] <= 8192 && size[1] <= 8192, "{size:?}");
        assert!(u64::from(size[0]) * u64::from(size[1]) <= 8_388_608, "{size:?}");
        let aspect = f64::from(size[0]) / f64::from(size[1]);
        assert!((aspect - 24492.0 / 11000.0).abs() < 0.01, "{size:?}");
        // Normal sizes pass through untouched; zero never reaches wgpu.
        assert_eq!(clamped_target_size([2232, 1000], 8192), [2232, 1000]);
        assert_eq!(clamped_target_size([0, 0], 8192), [1, 1]);
    }
}

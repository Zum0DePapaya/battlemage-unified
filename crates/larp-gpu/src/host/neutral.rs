//! The 1x1 mid-grey texture that plain 2D shader views waiting for an upload
//! or unmade show instead of a null view's zeros, which the title's YCoCg and
//! two-channel normal shaders turn bright green (larpcity #1818, setsumi-vrc).

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::transition;

/// Format of the 1x1 stand-in texture.
pub(crate) const NEUTRAL_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;

/// Stand-in texel: mid-grey RGB (`0x80` ≈ 0.502 in UNORM) so YCoCg and
/// two-channel normal shaders avoid bright green, with alpha `0x00` so
/// unstreamed RGBA smoke/particles/decals stay transparent and alpha-tested
/// cutouts discard cleanly (MinixS `3da7f52`).
pub(crate) const NEUTRAL_TEXEL: [u8; 4] = [0x80, 0x80, 0x80, 0x00];

/// Encodes a 4-component SRV swizzle matching C++ `D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING`.
const fn encode_shader_4_component_mapping(r: u32, g: u32, b: u32, a: u32) -> u32 {
    const MASK: u32 = D3D12_SHADER_COMPONENT_MAPPING_MASK;
    const SHIFT: u32 = D3D12_SHADER_COMPONENT_MAPPING_SHIFT;
    (r & MASK)
        | ((g & MASK) << SHIFT)
        | ((b & MASK) << (SHIFT * 2))
        | ((a & MASK) << (SHIFT * 3))
        | D3D12_SHADER_COMPONENT_MAPPING_ALWAYS_SET_BIT_AVOIDING_ZEROMEM_MISTAKES
}

/// D3D12 row pitch for a 1x1 `R8G8B8A8_UNORM` upload footprint (256-byte aligned).
pub(crate) const NEUTRAL_ROW_PITCH: u32 = 256;

/// The shader-read state [`make_neutral_texture`] leaves its texture in.
pub(crate) const NEUTRAL_SHADER_READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATES(
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0,
);

/// Resource description of the 1x1 `R8G8B8A8_UNORM` stand-in texture.
pub(crate) fn neutral_texture_desc() -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 1,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: NEUTRAL_FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    }
}

/// Shader resource view description binding the 1x1 stand-in texture as plain 2D.
/// When `force_alpha_one` is true, component A is mapped to `FORCE_VALUE_1` (5)
/// so non-alpha formats (e.g. BC5/R8G8 normal maps, BGRX) still read `A = 1.0`.
#[allow(dead_code)] // Re-export in `host.rs` kept untouched per Wave 7E file scope.
pub(crate) fn neutral_srv_desc_for(force_alpha_one: bool) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    let mapping = if force_alpha_one {
        encode_shader_4_component_mapping(0, 1, 2, 5)
    } else {
        D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING
    };
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: NEUTRAL_FORMAT,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: mapping,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    }
}

/// Shader resource view description binding the 1x1 stand-in texture as plain 2D.
pub(crate) fn neutral_srv_desc() -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    neutral_srv_desc_for(false)
}

/// Fills the upload row buffer with [`NEUTRAL_TEXEL`] (`[0x80, 0x80, 0x80, 0x00]`).
pub(crate) fn fill_neutral_upload(bytes: &mut [u8]) {
    for pixel in bytes.chunks_exact_mut(4) {
        pixel.copy_from_slice(&NEUTRAL_TEXEL);
    }
}

/// Makes the 1x1 `R8G8B8A8_UNORM` mid-grey (`0x80`) stand-in texture: uploads
/// its texel on `direct_queue`, moves it to [`NEUTRAL_SHADER_READ`] and waits.
pub(crate) fn make_neutral_texture(
    device: &ID3D12Device,
    direct_queue: &ID3D12CommandQueue,
) -> windows::core::Result<ID3D12Resource> {
    // SAFETY: plain resource creation and a copy and transition on a direct
    // queue; `from` and `made` live until the fence is reached.
    unsafe {
        let buffer = |width: u64| D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: width,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut made: Option<ID3D12Resource> = None;
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &neutral_texture_desc(),
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut made,
        )?;
        let made = made.ok_or_else(windows::core::Error::empty)?;
        let mut from: Option<ID3D12Resource> = None;
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &buffer(u64::from(NEUTRAL_ROW_PITCH)),
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut from,
        )?;
        let from = from.ok_or_else(windows::core::Error::empty)?;
        let mut data = std::ptr::null_mut();
        from.Map(0, None, Some(&mut data))?;
        fill_neutral_upload(std::slice::from_raw_parts_mut(data.cast::<u8>(), NEUTRAL_ROW_PITCH as usize));
        from.Unmap(0, None);

        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(made.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let source = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(from.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: NEUTRAL_FORMAT,
                        Width: 1,
                        Height: 1,
                        Depth: 1,
                        RowPitch: NEUTRAL_ROW_PITCH,
                    },
                },
            },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &source, None);
        let _ = std::mem::ManuallyDrop::into_inner(to.pResource);
        let _ = std::mem::ManuallyDrop::into_inner(source.pResource);
        list.ResourceBarrier(&[transition(&made, D3D12_RESOURCE_STATE_COPY_DEST, NEUTRAL_SHADER_READ)]);
        list.Close()?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        direct_queue.ExecuteCommandLists(&[Some(list.cast()?)]);
        direct_queue.Signal(&fence, 1)?;
        fence.SetEventOnCompletion(1, HANDLE::default())?;
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_texture_spec_is_1x1_mid_grey_rgba8_in_shader_read_state() {
        let desc = neutral_texture_desc();
        assert_eq!(desc.Dimension, D3D12_RESOURCE_DIMENSION_TEXTURE2D);
        assert_eq!(desc.Width, 1);
        assert_eq!(desc.Height, 1);
        assert_eq!(desc.DepthOrArraySize, 1);
        assert_eq!(desc.MipLevels, 1);
        assert_eq!(desc.Format, DXGI_FORMAT_R8G8B8A8_UNORM);
        assert_eq!(desc.SampleDesc.Count, 1);

        let srv = neutral_srv_desc();
        assert_eq!(srv.Format, DXGI_FORMAT_R8G8B8A8_UNORM);
        assert_eq!(srv.ViewDimension, D3D12_SRV_DIMENSION_TEXTURE2D);
        assert_eq!(srv.Shader4ComponentMapping, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING);
        assert_eq!(encode_shader_4_component_mapping(0, 1, 2, 3), D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING);
        // SAFETY: `ViewDimension` is `D3D12_SRV_DIMENSION_TEXTURE2D`.
        assert_eq!(unsafe { srv.Anonymous.Texture2D.MipLevels }, 1);

        let srv_alpha1 = neutral_srv_desc_for(true);
        assert_eq!(srv_alpha1.Format, DXGI_FORMAT_R8G8B8A8_UNORM);
        assert_eq!(srv_alpha1.ViewDimension, D3D12_SRV_DIMENSION_TEXTURE2D);
        assert_eq!(
            srv_alpha1.Shader4ComponentMapping,
            encode_shader_4_component_mapping(0, 1, 2, 5)
        );
        // Component 3 (A) must be D3D12_SHADER_COMPONENT_MAPPING_FORCE_VALUE_1 (5).
        assert_eq!(
            (srv_alpha1.Shader4ComponentMapping >> (D3D12_SHADER_COMPONENT_MAPPING_SHIFT * 3))
                & D3D12_SHADER_COMPONENT_MAPPING_MASK,
            D3D12_SHADER_COMPONENT_MAPPING_FORCE_VALUE_1.0 as u32
        );

        assert_eq!(
            NEUTRAL_SHADER_READ.0,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0
        );
        assert_eq!(NEUTRAL_ROW_PITCH % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT, 0);

        let mut upload = [0xffu8; NEUTRAL_ROW_PITCH as usize];
        fill_neutral_upload(&mut upload);
        assert_eq!(&upload[..4], &[0x80, 0x80, 0x80, 0x00]);
        assert!(upload.chunks_exact(4).all(|px| px == [0x80, 0x80, 0x80, 0x00]));
    }
}

//! Turns pictures of the desktop into what encoders take, NV12, on the GPU,
//! and draws the mouse pointer into them (`docs/DECISIONS.md` D32).
//!
//! The result is BT.709 in *limited* range. Not every encoder transform says
//! full range in its stream when it is told so, and a stream that says nothing
//! means limited range, in the standards and to the decoders.

use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RENDER_TARGET_VIEW_DESC_0,
    D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_TEX2D_RTV, D3D11_VIEWPORT, ID3D11Buffer,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM,
    DXGI_FORMAT_R8G8_UNORM,
};
use windows::core::{Result, s};

use super::gpu::{Gpu, create};

/// A chroma sample sits on the left one of its two columns and between its two
/// rows, as the viewer draws it (MPEG-2). So the neighbours on both sides
/// count half.
const SHADER: &str = "
Texture2D<float4> desktop : register(t0);
Texture2D<float4> pointer : register(t1);

cbuffer Constants : register(b0) {
    int2 origin;
    int2 extent;
};

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

float3 seen(int2 at) {
    float3 color = desktop.Load(int3(at, 0)).rgb;
    int2 inside = at - origin;
    if (all(inside >= 0) && all(inside < extent)) {
        float4 cover = pointer.Load(int3(inside, 0));
        float3 flip = pointer.Load(int3(inside.x, inside.y + extent.y, 0)).rgb;
        color = lerp(color, cover.rgb, cover.a);
        color = (uint3(color * 255 + 0.5) ^ uint3(flip * 255 + 0.5)) / 255.0;
    }
    return color;
}

float luma(float4 at : SV_Position) : SV_Target {
    return (16 + 219 * dot(LUMA, seen(int2(at.xy)))) / 255;
}

float2 chroma(float4 at : SV_Position) : SV_Target {
    int2 here = int2(at.xy) * 2;
    int before = max(here.x - 1, 0);
    float3 color = 0;
    for (int row = 0; row < 2; row++) {
        color += seen(int2(before, here.y + row));
        color += seen(here + int2(0, row)) * 2;
        color += seen(here + int2(1, row));
    }
    color /= 8;
    float2 difference = (color.br - dot(LUMA, color)) / float2(1.8556, 1.5748);
    return (128 + 224 * difference) / 255;
}
";

/// The pipeline keeps the last picture, the encoder may still read the one
/// before it, and the third is drawn.
const PICTURES: usize = 3;

/// The look of a mouse pointer, BGRA. The upper half holds its colors and how
/// much they cover, the lower half the bits of the screen that it flips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// A pointer shape on the GPU.
pub struct Pointer {
    view: ID3D11ShaderResourceView,
    extent: [i32; 2],
}

/// The shader's constants.
#[repr(C)]
#[derive(Default)]
struct Constants {
    origin: [i32; 2],
    /// Zero without a pointer.
    extent: [i32; 2],
}

struct Target {
    picture: ID3D11Texture2D,
    luma: ID3D11RenderTargetView,
    chroma: ID3D11RenderTargetView,
}

pub struct Converter {
    gpu: Gpu,
    size: (u32, u32),
    vertex: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    constants: ID3D11Buffer,
    targets: [Target; PICTURES],
    next: usize,
}

impl Converter {
    /// For pictures of this size, which must be even.
    pub fn new(gpu: Gpu, width: u32, height: u32) -> Result<Converter> {
        let size = (width, height);
        let target = || -> Result<Target> {
            let picture = gpu.picture(DXGI_FORMAT_NV12, size, D3D11_BIND_RENDER_TARGET)?;
            Ok(Target {
                luma: plane(&gpu, &picture, DXGI_FORMAT_R8_UNORM)?,
                chroma: plane(&gpu, &picture, DXGI_FORMAT_R8G8_UNORM)?,
                picture,
            })
        };
        Ok(Converter {
            size,
            vertex: gpu.triangle()?,
            luma: gpu.pixel_shader(SHADER, s!("luma"))?,
            chroma: gpu.pixel_shader(SHADER, s!("chroma"))?,
            constants: gpu.constants(size_of::<Constants>())?,
            targets: [target()?, target()?, target()?],
            next: 0,
            gpu,
        })
    }

    pub fn pointer(&self, shape: &Shape) -> Result<Pointer> {
        let size = (shape.width, shape.height * 2);
        let texture = self
            .gpu
            .picture(DXGI_FORMAT_B8G8R8A8_UNORM, size, Default::default())?;
        assert_eq!(shape.pixels.len(), (size.0 * size.1 * 4) as usize);
        let data = shape.pixels.as_ptr().cast();
        // SAFETY: the pixels fill the texture without gaps, as just checked.
        unsafe {
            let context = &self.gpu.context;
            context.UpdateSubresource(&texture, 0, None, data, size.0 * 4, 0);
        }
        Ok(Pointer {
            view: self.gpu.view(&texture)?,
            extent: [shape.width as i32, shape.height as i32],
        })
    }

    /// Draws `desktop`, a BGRA picture of the size, with the pointer at this
    /// place. The result stays as it is until two more were drawn.
    pub fn convert(
        &mut self,
        desktop: &ID3D11ShaderResourceView,
        pointer: Option<(&Pointer, [i32; 2])>,
    ) -> ID3D11Texture2D {
        let target = &self.targets[self.next];
        self.next = (self.next + 1) % PICTURES;
        let constants = pointer.map_or_else(Constants::default, |(pointer, origin)| Constants {
            origin,
            extent: pointer.extent,
        });
        let views = [
            Some(desktop.clone()),
            pointer.map(|(pointer, _)| pointer.view.clone()),
        ];
        let context = &self.gpu.context;
        // SAFETY: all objects belong to this context's device; the constants
        // fill their buffer. Everything is unbound again, so that the next
        // picture may be copied in and the encoder may read this one.
        unsafe {
            let data = (&raw const constants).cast();
            context.UpdateSubresource(&self.constants, 0, None, data, 0, 0);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            context.PSSetShaderResources(0, Some(&views));
            for (view, shader, shrink) in [
                (&target.luma, &self.luma, 1),
                (&target.chroma, &self.chroma, 2),
            ] {
                context.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
                context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: (self.size.0 / shrink) as f32,
                    Height: (self.size.1 / shrink) as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                context.PSSetShader(shader, None);
                context.Draw(3, 0);
            }
            context.OMSetRenderTargets(None, None);
            context.PSSetShaderResources(0, Some(&[None, None]));
        }
        target.picture.clone()
    }
}

/// A target that draws into one plane of an NV12 texture; the format selects
/// the plane.
fn plane(
    gpu: &Gpu,
    picture: &ID3D11Texture2D,
    format: DXGI_FORMAT,
) -> Result<ID3D11RenderTargetView> {
    let desc = D3D11_RENDER_TARGET_VIEW_DESC {
        Format: format,
        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
        },
    };
    let device = &gpu.device;
    // SAFETY: the description is a live value for a view of this kind.
    create(|view| unsafe { device.CreateRenderTargetView(picture, Some(&desc), Some(view)) })
}

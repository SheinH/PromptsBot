use anyhow::{anyhow, Result};
use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_WRITE_DISCARD, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::AddFontMemResourceEx;
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::app::{format_time, ConnectionState};
use crate::prompt::{PromptItem, PromptStatus};
use crate::ui::capture::RegionCapture;
use crate::ui::cards::{
    header_buttons, settings_button, CardLayout, HitTarget, CARD_PAD_TOP, CARD_PAD_X,
    CORNER_RADIUS, HEADER_HEIGHT, WINDOW_PAD,
};

const BLUR_HLSL: &str = include_str!("../../shaders/blur.hlsl");
const GLASS_HLSL: &str = include_str!("../../shaders/glass.hlsl");
const SF_PRO_REGULAR: &[u8] = include_bytes!("../../assets/fonts/SF-Pro-Text-Regular.otf");
const SF_PRO_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/SF-Pro-Text-Semibold.otf");

// Exact SF Symbols Plane-16 PUA code points verified from bundled SF-Pro-Text-Regular.otf:
//   uni100185.medium = checkmark
//   uni100184.medium = xmark
const SF_CHECKMARK: &str = "\u{100185}";
const SF_XMARK: &str = "\u{100184}";

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurConstants {
    texel_size: [f32; 2],
    direction: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GlassConstants {
    viewport_size: [f32; 2],
    card_center: [f32; 2],
    card_half_size: [f32; 2],
    corner_radius: f32,
    opacity: f32,
    subdued: f32,
    hovered: f32,
    is_error: f32,
    has_capture: f32,
    uv_scale: [f32; 2],
    uv_offset: [f32; 2],
}

struct BlurTargets {
    width: u32,
    height: u32,
    _tex_a: ID3D11Texture2D,
    rtv_a: ID3D11RenderTargetView,
    srv_a: ID3D11ShaderResourceView,
    _tex_b: ID3D11Texture2D,
    rtv_b: ID3D11RenderTargetView,
    srv_b: ID3D11ShaderResourceView,
}

pub struct GlassRenderer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swapchain: IDXGISwapChain1,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    d2d_ctx: ID2D1DeviceContext,
    _dwrite: IDWriteFactory,

    // HLSL pipeline
    blur_vs: ID3D11VertexShader,
    blur_ps: ID3D11PixelShader,
    glass_vs: ID3D11VertexShader,
    glass_ps: ID3D11PixelShader,
    blur_cb: ID3D11Buffer,
    glass_cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend_premul: ID3D11BlendState,

    // Text formats
    fmt_title: IDWriteTextFormat,
    fmt_meta: IDWriteTextFormat,
    fmt_meta_right: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_action: IDWriteTextFormat,
    fmt_pill: IDWriteTextFormat,

    // Brushes
    brush_white: ID2D1SolidColorBrush,
    brush_muted: ID2D1SolidColorBrush,
    brush_body: ID2D1SolidColorBrush,
    brush_green: ID2D1SolidColorBrush,
    brush_yellow: ID2D1SolidColorBrush,
    brush_red: ID2D1SolidColorBrush,
    brush_grey: ID2D1SolidColorBrush,
    brush_header_bg: ID2D1SolidColorBrush,
    brush_btn_bg: ID2D1SolidColorBrush,
    brush_btn_hover: ID2D1SolidColorBrush,
    brush_btn_active: ID2D1SolidColorBrush,
    brush_btn_active_hover: ID2D1SolidColorBrush,
    brush_reject_bg: ID2D1SolidColorBrush,
    brush_reject_hover: ID2D1SolidColorBrush,
    brush_copied_bg: ID2D1SolidColorBrush,
    brush_copied_hover: ID2D1SolidColorBrush,

    // Size state
    width: u32,
    height: u32,
    rtv: Option<ID3D11RenderTargetView>,
    blur_targets: Option<BlurTargets>,
    capture: RegionCapture,
}

fn compile_shader(source: &str, entry: &str, target: &str) -> Result<ID3DBlob> {
    let mut blob: Option<ID3DBlob> = None;
    let mut err_blob: Option<ID3DBlob> = None;
    let entry_c = std::ffi::CString::new(entry)?;
    let target_c = std::ffi::CString::new(target)?;
    let hr = unsafe {
        D3DCompile(
            source.as_ptr() as *const _,
            source.len(),
            None,
            None,
            None,
            PCSTR(entry_c.as_ptr() as *const u8),
            PCSTR(target_c.as_ptr() as *const u8),
            0,
            0,
            &mut blob,
            Some(&mut err_blob),
        )
    };
    if hr.is_err() {
        let msg = if let Some(err) = err_blob {
            unsafe {
                let ptr = err.GetBufferPointer() as *const u8;
                let len = err.GetBufferSize();
                String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
            }
        } else {
            format!("{hr:?}")
        };
        return Err(anyhow!("HLSL compile error ({entry}/{target}): {msg}"));
    }
    blob.ok_or_else(|| anyhow!("HLSL compiler returned empty blob"))
}

fn create_dynamic_cb(device: &ID3D11Device, byte_width: u32) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: byte_width,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        ..Default::default()
    };
    let mut buf: Option<ID3D11Buffer> = None;
    unsafe {
        device.CreateBuffer(&desc, None, Some(&mut buf))?;
    }
    buf.ok_or_else(|| anyhow!("CreateBuffer returned null"))
}

fn register_bundled_fonts() -> &'static str {
    let mut loaded = 0u32;
    let mut count = 0u32;
    unsafe {
        let h1 = AddFontMemResourceEx(
            SF_PRO_REGULAR.as_ptr() as *const _,
            SF_PRO_REGULAR.len() as u32,
            None,
            &mut count,
        );
        if !h1.is_invalid() {
            loaded += 1;
        }
        let h2 = AddFontMemResourceEx(
            SF_PRO_SEMIBOLD.as_ptr() as *const _,
            SF_PRO_SEMIBOLD.len() as u32,
            None,
            &mut count,
        );
        if !h2.is_invalid() {
            loaded += 1;
        }
    }
    if loaded > 0 {
        "SF Pro Text"
    } else {
        "Segoe UI"
    }
}

fn make_text_format(
    dw: &IDWriteFactory,
    family_name: &str,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    vcenter: bool,
) -> Result<IDWriteTextFormat> {
    let family: Vec<u16> = family_name.encode_utf16().chain(std::iter::once(0)).collect();
    let locale: Vec<u16> = "en-us\0".encode_utf16().collect();
    unsafe {
        let fmt = dw.CreateTextFormat(
            windows::core::PCWSTR(family.as_ptr()),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            windows::core::PCWSTR(locale.as_ptr()),
        )?;
        fmt.SetTextAlignment(align)?;
        if vcenter {
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        }
        fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
        Ok(fmt)
    }
}

impl GlassRenderer {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);

        let mut device: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
        }
        let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice returned null device"))?;
        let ctx = ctx.ok_or_else(|| anyhow!("D3D11CreateDevice returned null context"))?;

        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = unsafe { dxgi_device.GetAdapter()? };
        let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };

        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swapchain = unsafe { dxgi_factory.CreateSwapChainForComposition(&device, &sc_desc, None)? };

        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true)? };
        let dcomp_visual = unsafe { dcomp_device.CreateVisual()? };
        unsafe {
            dcomp_visual.SetContent(&swapchain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;
            dcomp_device.Commit()?;
        }

        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let d2d_device: ID2D1Device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
        let d2d_ctx = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        // Apple-style grayscale text antialiasing (ClearType fringes on transparent premultiplied glass).
        unsafe {
            d2d_ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }

        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        // Compile HLSL shaders
        let blur_vs_blob = compile_shader(BLUR_HLSL, "VSMain", "vs_5_0")?;
        let blur_ps_blob = compile_shader(BLUR_HLSL, "PSMain", "ps_5_0")?;
        let glass_vs_blob = compile_shader(GLASS_HLSL, "VSMain", "vs_5_0")?;
        let glass_ps_blob = compile_shader(GLASS_HLSL, "PSMain", "ps_5_0")?;

        let (blur_vs, blur_ps, glass_vs, glass_ps) = unsafe {
            let mut bvs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(
                std::slice::from_raw_parts(blur_vs_blob.GetBufferPointer() as *const u8, blur_vs_blob.GetBufferSize()),
                None,
                Some(&mut bvs),
            )?;
            let mut bps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(
                std::slice::from_raw_parts(blur_ps_blob.GetBufferPointer() as *const u8, blur_ps_blob.GetBufferSize()),
                None,
                Some(&mut bps),
            )?;
            let mut gvs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(
                std::slice::from_raw_parts(glass_vs_blob.GetBufferPointer() as *const u8, glass_vs_blob.GetBufferSize()),
                None,
                Some(&mut gvs),
            )?;
            let mut gps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(
                std::slice::from_raw_parts(glass_ps_blob.GetBufferPointer() as *const u8, glass_ps_blob.GetBufferSize()),
                None,
                Some(&mut gps),
            )?;
            (bvs.unwrap(), bps.unwrap(), gvs.unwrap(), gps.unwrap())
        };

        let blur_cb = create_dynamic_cb(&device, std::mem::size_of::<BlurConstants>() as u32)?;
        let glass_cb = create_dynamic_cb(&device, std::mem::size_of::<GlassConstants>() as u32)?;

        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let sampler = unsafe {
            let mut s: Option<ID3D11SamplerState> = None;
            device.CreateSamplerState(&sampler_desc, Some(&mut s))?;
            s.unwrap()
        };

        let blend_desc = D3D11_BLEND_DESC {
            RenderTarget: [
                D3D11_RENDER_TARGET_BLEND_DESC {
                    BlendEnable: true.into(),
                    SrcBlend: D3D11_BLEND_ONE,
                    DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                    BlendOp: D3D11_BLEND_OP_ADD,
                    SrcBlendAlpha: D3D11_BLEND_ONE,
                    DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                    BlendOpAlpha: D3D11_BLEND_OP_ADD,
                    RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
                },
                D3D11_RENDER_TARGET_BLEND_DESC::default(),
                D3D11_RENDER_TARGET_BLEND_DESC::default(),
                D3D11_RENDER_TARGET_BLEND_DESC::default(),
                D3D11_RENDER_TARGET_BLEND_DESC::default(),
                D3D11_RENDER_TARGET_BLEND_DESC::default(),
                D3D11_RENDER_TARGET_BLEND_DESC::default(),
                D3D11_RENDER_TARGET_BLEND_DESC::default(),
            ],
            ..Default::default()
        };
        let blend_premul = unsafe {
            let mut b: Option<ID3D11BlendState> = None;
            device.CreateBlendState(&blend_desc, Some(&mut b))?;
            b.unwrap()
        };

        let font_family = register_bundled_fonts();
        // Measured macOS toast typography (swiftui-prompt-panel-specs.md):
        //   Title = 13pt Bold (700), Body = 13pt Regular (400), Timestamp = 11pt Regular, Button = 13pt Regular
        let fmt_title = make_text_format(&dwrite, font_family, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
        let fmt_meta = make_text_format(&dwrite, font_family, 13.0, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
        let fmt_meta_right = make_text_format(&dwrite, font_family, 11.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, true)?;
        let fmt_body = make_text_format(&dwrite, font_family, 13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, false)?;
        let fmt_action = make_text_format(&dwrite, font_family, 12.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
        let fmt_pill = make_text_format(&dwrite, font_family, 13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER, true)?;

        let d2d_rt: ID2D1RenderTarget = d2d_ctx.cast()?;
        let mk_brush = |r: f32, g: f32, b: f32, a: f32| -> Result<ID2D1SolidColorBrush> {
            unsafe {
                Ok(d2d_rt.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None)?)
            }
        };

        // Measured macOS 27.2 Dark Toast colors (swiftui-prompt-panel-specs.md):
        //   Title/Body = #FFFFFF, Timestamp = white @ 55%
        //   Accept label+icon = #64F592 (brightened #30D158)
        //   Reject label+icon = #FF8A86 (brightened #FF4245)
        //   Both buttons share the SAME neutral dark fill: #545454 @ 64%
        let brush_white = mk_brush(1.0, 1.0, 1.0, 1.0)?;
        let brush_muted = mk_brush(1.0, 1.0, 1.0, 0.55)?;
        let brush_body = mk_brush(1.0, 1.0, 1.0, 1.0)?;
        let brush_green = mk_brush(0.45, 0.96, 0.62, 1.0)?;
        let brush_yellow = mk_brush(0.98, 0.78, 0.25, 1.0)?;
        let brush_red = mk_brush(1.00, 0.54, 0.52, 1.0)?;
        let brush_grey = mk_brush(1.0, 1.0, 1.0, 0.25)?;
        let brush_header_bg = mk_brush(0.08, 0.09, 0.13, 0.68)?;
        // Both buttons are completely uncolored/transparent neutral glass with colored text only.
        let brush_btn_bg = mk_brush(1.0, 1.0, 1.0, 0.06)?;
        let brush_btn_hover = mk_brush(1.0, 1.0, 1.0, 0.14)?;
        let brush_btn_active = mk_brush(1.0, 1.0, 1.0, 0.06)?;
        let brush_btn_active_hover = mk_brush(1.0, 1.0, 1.0, 0.14)?;
        let brush_reject_bg = mk_brush(1.0, 1.0, 1.0, 0.06)?;
        let brush_reject_hover = mk_brush(1.0, 1.0, 1.0, 0.14)?;
        let brush_copied_bg = mk_brush(1.0, 1.0, 1.0, 0.04)?;
        let brush_copied_hover = mk_brush(1.0, 1.0, 1.0, 0.12)?;

        let mut renderer = Self {
            device,
            ctx,
            swapchain,
            dcomp_device,
            _dcomp_target: dcomp_target,
            _dcomp_visual: dcomp_visual,
            d2d_ctx,
            _dwrite: dwrite,
            blur_vs,
            blur_ps,
            glass_vs,
            glass_ps,
            blur_cb,
            glass_cb,
            sampler,
            blend_premul,
            fmt_title,
            fmt_meta,
            fmt_meta_right,
            fmt_body,
            fmt_action,
            fmt_pill,
            brush_white,
            brush_muted,
            brush_body,
            brush_green,
            brush_yellow,
            brush_red,
            brush_grey,
            brush_header_bg,
            brush_btn_bg,
            brush_btn_hover,
            brush_btn_active,
            brush_btn_active_hover,
            brush_reject_bg,
            brush_reject_hover,
            brush_copied_bg,
            brush_copied_hover,
            width: w,
            height: h,
            rtv: None,
            blur_targets: None,
            capture: RegionCapture::new(),
        };
        renderer.attach_backbuffer(96.0)?;
        Ok(renderer)
    }

    fn attach_backbuffer(&mut self, dpi: f32) -> Result<()> {
        unsafe {
            self.d2d_ctx.SetTarget(None);
            self.rtv = None;

            let backbuf: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            self.device.CreateRenderTargetView(&backbuf, None, Some(&mut rtv))?;
            self.rtv = rtv;

            let dxgi_surface: IDXGISurface = backbuf.cast()?;
            let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target_bmp = self.d2d_ctx.CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&bmp_props))?;
            self.d2d_ctx.SetTarget(&target_bmp);
        }
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32, dpi: f32) -> Result<()> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return Ok(());
        }
        unsafe {
            self.d2d_ctx.SetTarget(None);
            self.rtv = None;
            self.swapchain
                .ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.width = w;
        self.height = h;
        self.blur_targets = None;
        self.attach_backbuffer(dpi)?;
        Ok(())
    }

    fn ensure_blur_targets(&mut self, src_w: u32, src_h: u32) -> Result<()> {
        let bw = (src_w / 2).max(1);
        let bh = (src_h / 2).max(1);
        if let Some(bt) = &self.blur_targets {
            if bt.width == bw && bt.height == bh {
                return Ok(());
            }
        }
        let mk_rt = |w: u32, h: u32| -> Result<(ID3D11Texture2D, ID3D11RenderTargetView, ID3D11ShaderResourceView)> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            unsafe {
                let mut tex: Option<ID3D11Texture2D> = None;
                self.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
                let tex = tex.unwrap();
                let mut rtv: Option<ID3D11RenderTargetView> = None;
                self.device.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
                let mut srv: Option<ID3D11ShaderResourceView> = None;
                self.device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                Ok((tex, rtv.unwrap(), srv.unwrap()))
            }
        };
        let (tex_a, rtv_a, srv_a) = mk_rt(bw, bh)?;
        let (tex_b, rtv_b, srv_b) = mk_rt(bw, bh)?;
        self.blur_targets = Some(BlurTargets {
            width: bw,
            height: bh,
            _tex_a: tex_a,
            rtv_a,
            srv_a,
            _tex_b: tex_b,
            rtv_b,
            srv_b,
        });
        Ok(())
    }

    fn run_blur_pass(&self, src_srv: &ID3D11ShaderResourceView, dst_rtv: &ID3D11RenderTargetView, bw: u32, bh: u32, dir: [f32; 2]) {
        let cb = BlurConstants {
            texel_size: [1.0 / bw as f32, 1.0 / bh as f32],
            direction: dir,
        };
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self.ctx.Map(&self.blur_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_ok() {
                *(mapped.pData as *mut BlurConstants) = cb;
                self.ctx.Unmap(&self.blur_cb, 0);
            }
            let vp = D3D11_VIEWPORT {
                Width: bw as f32,
                Height: bh as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.OMSetRenderTargets(Some(&[Some(dst_rtv.clone())]), None);
            self.ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.blur_vs, None);
            self.ctx.PSSetShader(&self.blur_ps, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.blur_cb.clone())]));
            self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.ctx.PSSetShaderResources(0, Some(&[Some(src_srv.clone())]));
            self.ctx.Draw(3, 0);
            // Unbind SRV so next pass can bind as RTV safely
            self.ctx.PSSetShaderResources(0, Some(&[None]));
        }
    }

    pub fn render(
        &mut self,
        hwnd: HWND,
        dpi_scale: f32,
        prompts: &[PromptItem],
        layouts: &[CardLayout],
        conn_state: &ConnectionState,
        hovered_target: HitTarget,
        show_history: bool,
        can_undo: bool,
        recapture: bool,
    ) -> Result<()> {
        let hovered_id = match hovered_target {
            HitTarget::Copy(id) | HitTarget::Dismiss(id) | HitTarget::ToggleExpand(id) => Some(id),
            HitTarget::ToggleHistory | HitTarget::Undo | HitTarget::OpenSettings | HitTarget::None => None,
        };
        let mut win_rect = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut win_rect) };

        let mut has_capture = false;
        if recapture && self.width > 0 && self.height > 0 {
            has_capture = self.capture.capture_region(
                &self.device,
                &self.ctx,
                hwnd,
                win_rect.left,
                win_rect.top,
                self.width as i32,
                self.height as i32,
            );
        } else if self.capture.srv().is_some() {
            has_capture = true;
        }

        if has_capture {
            let (cw, ch) = self.capture.size();
            self.ensure_blur_targets(cw, ch)?;
            if let (Some(sharp_srv), Some(bt)) = (self.capture.srv(), &self.blur_targets) {
                // Apple's 13-tap diamond Gaussian frost (two cascading passes)
                self.run_blur_pass(sharp_srv, &bt.rtv_a, bt.width, bt.height, [1.0, 0.0]);
                self.run_blur_pass(&bt.srv_a, &bt.rtv_b, bt.width, bt.height, [1.8, 0.0]);
            }
        }

        let Some(rtv) = self.rtv.clone() else {
            return Ok(());
        };

        unsafe {
            // Clear to fully transparent
            let clear = [0.0f32, 0.0, 0.0, 0.0];
            self.ctx.ClearRenderTargetView(&rtv, &clear);

            let vp = D3D11_VIEWPORT {
                Width: self.width as f32,
                Height: self.height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            self.ctx.OMSetBlendState(&self.blend_premul, None, 0xFFFF_FFFF);
            self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.glass_vs, None);
            self.ctx.PSSetShader(&self.glass_ps, None);
            self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

            if has_capture {
                if let (Some(bt), Some(sharp)) = (&self.blur_targets, self.capture.srv()) {
                    self.ctx.PSSetShaderResources(
                        0,
                        Some(&[Some(bt.srv_b.clone()), Some(sharp.clone())]),
                    );
                }
            }

            // Render liquid glass background for each visible card
            for (item, layout) in prompts.iter().zip(layouts.iter()) {
                let l = layout.bounds.left * dpi_scale;
                let t = layout.bounds.top * dpi_scale;
                let r = layout.bounds.right * dpi_scale;
                let b = layout.bounds.bottom * dpi_scale;
                if b < 0.0 || t > self.height as f32 {
                    continue;
                }
                let cb = GlassConstants {
                    viewport_size: [self.width as f32, self.height as f32],
                    card_center: [(l + r) * 0.5, (t + b) * 0.5],
                    card_half_size: [(r - l) * 0.5, (b - t) * 0.5],
                    corner_radius: CORNER_RADIUS * dpi_scale,
                    opacity: 1.0,
                    subdued: if item.copied || item.dismissed { 1.0 } else { 0.0 },
                    hovered: if hovered_id == Some(item.message_id) { 1.0 } else { 0.0 },
                    is_error: if item.status == PromptStatus::Error { 1.0 } else { 0.0 },
                    has_capture: if has_capture { 1.0 } else { 0.0 },
                    uv_scale: [1.0, 1.0],
                    uv_offset: [0.0, 0.0],
                };
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if self.ctx.Map(&self.glass_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_ok() {
                    *(mapped.pData as *mut GlassConstants) = cb;
                    self.ctx.Unmap(&self.glass_cb, 0);
                }
                self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.glass_cb.clone())]));
                self.ctx.Draw(3, 0);
            }

            self.ctx.PSSetShaderResources(0, Some(&[None, None]));

            // Draw crisp DirectWrite text & controls OUTSIDE the glass shader
            self.d2d_ctx.BeginDraw();
            self.draw_header(conn_state, prompts.len(), show_history, can_undo, hovered_target);
            for (item, layout) in prompts.iter().zip(layouts.iter()) {
                if layout.bounds.bottom < HEADER_HEIGHT || layout.bounds.top > (self.height as f32 / dpi_scale) {
                    continue;
                }
                self.draw_card_text(item, layout, hovered_target);
            }
            let _ = self.d2d_ctx.EndDraw(None, None);

            let _ = self.swapchain.Present(1, DXGI_PRESENT(0));
            let _ = self.dcomp_device.Commit();
        }
        Ok(())
    }

    unsafe fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: D2D_RECT_F,
        brush: &ID2D1SolidColorBrush,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.d2d_ctx.DrawText(
            &wide,
            fmt,
            &rect,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    unsafe fn draw_header(
        &self,
        conn_state: &ConnectionState,
        count: usize,
        show_history: bool,
        can_undo: bool,
        hovered_target: HitTarget,
    ) {
        let width_dip = (self.width as f32) / self.dpi_scale_cached();
        let pill = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: WINDOW_PAD,
                top: 6.0,
                right: width_dip - WINDOW_PAD,
                bottom: HEADER_HEIGHT - 2.0,
            },
            radiusX: 14.0,
            radiusY: 14.0,
        };
        self.d2d_ctx.FillRoundedRectangle(&pill, &self.brush_header_bg);

        let (undo_r, hist_r) = header_buttons(width_dip);

        // Title on the left
        self.draw_text(
            "PromptsBot",
            &self.fmt_title,
            D2D_RECT_F {
                left: WINDOW_PAD + 14.0,
                top: 6.0,
                right: undo_r.left - 6.0,
                bottom: HEADER_HEIGHT - 2.0,
            },
            &self.brush_white,
        );

        // Undo pill button
        let undo_pill = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: undo_r.left,
                top: undo_r.top,
                right: undo_r.right,
                bottom: undo_r.bottom,
            },
            radiusX: 8.0,
            radiusY: 8.0,
        };
        self.d2d_ctx.FillRoundedRectangle(
            &undo_pill,
            if can_undo && hovered_target == HitTarget::Undo {
                &self.brush_btn_hover
            } else {
                &self.brush_btn_bg
            },
        );
        self.draw_text(
            "Undo",
            &self.fmt_pill,
            D2D_RECT_F {
                left: undo_r.left,
                top: undo_r.top,
                right: undo_r.right,
                bottom: undo_r.bottom,
            },
            if can_undo {
                &self.brush_white
            } else {
                &self.brush_muted
            },
        );

        // History toggle pill button
        let hist_pill = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: hist_r.left,
                top: hist_r.top,
                right: hist_r.right,
                bottom: hist_r.bottom,
            },
            radiusX: 8.0,
            radiusY: 8.0,
        };
        let hist_fill = match (show_history, hovered_target == HitTarget::ToggleHistory) {
            (true, true) => &self.brush_btn_active_hover,
            (true, false) => &self.brush_btn_active,
            (false, true) => &self.brush_btn_hover,
            (false, false) => &self.brush_btn_bg,
        };
        self.d2d_ctx.FillRoundedRectangle(&hist_pill, hist_fill);
        self.draw_text(
            "History",
            &self.fmt_pill,
            D2D_RECT_F {
                left: hist_r.left,
                top: hist_r.top,
                right: hist_r.right,
                bottom: hist_r.bottom,
            },
            if show_history {
                &self.brush_white
            } else {
                &self.brush_body
            },
        );

        let settings_r = settings_button(width_dip);
        let needs_setup = matches!(
            conn_state,
            ConnectionState::Disconnected | ConnectionState::Error(_)
        );

        if needs_setup {
            let setup_pill = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: settings_r.left,
                    top: settings_r.top,
                    right: settings_r.right,
                    bottom: settings_r.bottom,
                },
                radiusX: 8.0,
                radiusY: 8.0,
            };
            let fill = if hovered_target == HitTarget::OpenSettings {
                &self.brush_btn_active_hover
            } else {
                &self.brush_btn_active
            };
            self.d2d_ctx.FillRoundedRectangle(&setup_pill, fill);
            self.draw_text(
                "Setup",
                &self.fmt_pill,
                D2D_RECT_F {
                    left: settings_r.left,
                    top: settings_r.top,
                    right: settings_r.right,
                    bottom: settings_r.bottom,
                },
                &self.brush_white,
            );
        } else {
            if hovered_target == HitTarget::OpenSettings {
                let hover_pill = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: settings_r.left,
                        top: settings_r.top,
                        right: settings_r.right,
                        bottom: settings_r.bottom,
                    },
                    radiusX: 8.0,
                    radiusY: 8.0,
                };
                self.d2d_ctx.FillRoundedRectangle(&hover_pill, &self.brush_btn_hover);
            }
            let dot_brush = match conn_state {
                ConnectionState::Connected => &self.brush_green,
                ConnectionState::Connecting => &self.brush_yellow,
                ConnectionState::Error(_) => &self.brush_red,
                ConnectionState::Disconnected => &self.brush_grey,
            };
            let dot = D2D1_ELLIPSE {
                point: windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F {
                    x: width_dip - WINDOW_PAD - 36.0,
                    y: HEADER_HEIGHT * 0.5 + 2.0,
                },
                radiusX: 4.0,
                radiusY: 4.0,
            };
            self.d2d_ctx.FillEllipse(&dot, dot_brush);

            self.draw_text(
                &count.to_string(),
                &self.fmt_meta_right,
                D2D_RECT_F {
                    left: width_dip - WINDOW_PAD - 30.0,
                    top: 6.0,
                    right: width_dip - WINDOW_PAD - 12.0,
                    bottom: HEADER_HEIGHT - 2.0,
                },
                &self.brush_muted,
            );
        }
    }

    fn dpi_scale_cached(&self) -> f32 {
        let mut dpi_x = 96.0f32;
        let mut dpi_y = 96.0f32;
        unsafe {
            self.d2d_ctx.GetDpi(&mut dpi_x, &mut dpi_y);
        }
        (dpi_x / 96.0).max(0.5)
    }

    unsafe fn draw_card_text(&self, item: &PromptItem, layout: &CardLayout, hovered_target: HitTarget) {
        let b = layout.bounds;
        // Keep body text at full crisp contrast (white @ 85%) even on copied/dismissed cards.
        let body_brush = &self.brush_body;

        // Title (13pt Bold, #FFFFFF, x14 y14 h16)
        self.draw_text(
            &item.sender,
            &self.fmt_meta,
            D2D_RECT_F {
                left: b.left + CARD_PAD_X,
                top: b.top + CARD_PAD_TOP,
                right: b.right - CARD_PAD_X - 70.0,
                bottom: b.top + CARD_PAD_TOP + 16.0,
            },
            &self.brush_white,
        );

        // Timestamp flush right at x330, y16 h14
        let time_str = format_time(item.timestamp_unix);
        self.draw_text(
            &time_str,
            &self.fmt_meta_right,
            D2D_RECT_F {
                left: b.right - CARD_PAD_X - 70.0,
                top: b.top + CARD_PAD_TOP + 2.0,
                right: b.right - CARD_PAD_X,
                bottom: b.top + CARD_PAD_TOP + 16.0,
            },
            &self.brush_muted,
        );

        // Body text (13pt Regular, #FFFFFF, x14 y32 — 2pt below title)
        self.draw_text(
            &layout.display_text,
            &self.fmt_body,
            D2D_RECT_F {
                left: b.left + CARD_PAD_X,
                top: b.top + CARD_PAD_TOP + 18.0,
                right: b.right - CARD_PAD_X,
                bottom: layout.copy_btn.top - 10.0,
            },
            body_brush,
        );

        // Footer left: Show more / Show less (vertically centered with pills)
        let btn_top = layout.copy_btn.top;
        let btn_bot = layout.copy_btn.bottom;
        if layout.is_truncatable {
            let label = if layout.is_expanded { "Show less" } else { "Show more" };
            self.draw_text(
                label,
                &self.fmt_action,
                D2D_RECT_F {
                    left: b.left + CARD_PAD_X,
                    top: btn_top,
                    right: b.left + CARD_PAD_X + 90.0,
                    bottom: btn_bot,
                },
                &self.brush_body,
            );
        }

        // Concentric corner radius: card 20 - padding 14 = 6
        let rr = layout.reject_btn;
        let reject_pill = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rr.left,
                top: rr.top,
                right: rr.right,
                bottom: rr.bottom,
            },
            radiusX: 6.0,
            radiusY: 6.0,
        };
        let reject_hovered = hovered_target == HitTarget::Dismiss(item.message_id);
        self.d2d_ctx.FillRoundedRectangle(
            &reject_pill,
            if reject_hovered {
                &self.brush_reject_hover
            } else {
                &self.brush_reject_bg
            },
        );
        let reject_label = if item.dismissed && !item.copied {
            format!("{SF_XMARK} Rejected")
        } else {
            format!("{SF_XMARK} Reject")
        };
        self.draw_text(
            &reject_label,
            &self.fmt_pill,
            D2D_RECT_F {
                left: rr.left,
                top: rr.top,
                right: rr.right,
                bottom: rr.bottom,
            },
            &self.brush_red,
        );

        let cr = layout.copy_btn;
        let copy_pill = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: cr.left,
                top: cr.top,
                right: cr.right,
                bottom: cr.bottom,
            },
            radiusX: 6.0,
            radiusY: 6.0,
        };
        let copy_hovered = hovered_target == HitTarget::Copy(item.message_id);
        let (copy_bg, copy_fg, copy_label) = if item.copied {
            (
                if copy_hovered { &self.brush_copied_hover } else { &self.brush_copied_bg },
                &self.brush_green,
                format!("{SF_CHECKMARK} Copied"),
            )
        } else {
            (
                if copy_hovered { &self.brush_btn_active_hover } else { &self.brush_btn_active },
                &self.brush_green,
                format!("{SF_CHECKMARK} Copy"),
            )
        };
        self.d2d_ctx.FillRoundedRectangle(&copy_pill, copy_bg);
        self.draw_text(
            &copy_label,
            &self.fmt_pill,
            D2D_RECT_F {
                left: cr.left,
                top: cr.top,
                right: cr.right,
                bottom: cr.bottom,
            },
            copy_fg,
        );
    }
}

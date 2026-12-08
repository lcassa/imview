//! Contexto EGL + OpenGL ES 3 sobre a surface Wayland (libEGL/Mesa do sistema).

use std::ffi::c_void;

use khronos_egl as egl;
use wayland_client::{protocol::wl_surface::WlSurface, Connection, Proxy};
use wayland_egl::WlEglSurface;

pub struct Egl {
    egl: egl::Instance<egl::Static>,
    display: egl::Display,
    context: egl::Context,
    config: egl::Config,
    surface: Option<(egl::Surface, WlEglSurface)>,
}

// Os handles EGL valem para o processo inteiro. O contexto é criado na thread de
// inicialização sem nunca ficar "current" nela; só a thread principal o ativa (attach).
unsafe impl Send for Egl {}

impl Egl {
    pub fn new(conn: &Connection) -> Result<Egl, String> {
        let egl = egl::Instance::new(egl::Static);
        let wl_display = conn.backend().display_ptr() as *mut c_void;
        let display = unsafe { egl.get_display(wl_display) }.ok_or("eglGetDisplay falhou")?;
        egl.initialize(display).map_err(|e| format!("eglInitialize: {e}"))?;
        egl.bind_api(egl::OPENGL_ES_API).map_err(|e| format!("eglBindAPI: {e}"))?;

        let attrs = [
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES3_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::ALPHA_SIZE,
            0,
            egl::NONE,
        ];
        let config = egl
            .choose_first_config(display, &attrs)
            .map_err(|e| format!("eglChooseConfig: {e}"))?
            .ok_or("nenhuma configuração EGL com OpenGL ES 3")?;
        let ctx_attrs = [egl::CONTEXT_MAJOR_VERSION, 3, egl::CONTEXT_MINOR_VERSION, 0, egl::NONE];
        let context =
            egl.create_context(display, config, None, &ctx_attrs).map_err(|e| format!("eglCreateContext: {e}"))?;
        Ok(Egl { egl, display, context, config, surface: None })
    }

    /// Cria (ou redimensiona) a surface EGL da janela. Retorna true na primeira vez.
    pub fn attach(&mut self, wl_surface: &WlSurface, w: i32, h: i32) -> Result<bool, String> {
        if let Some((_, wl_egl)) = &self.surface {
            if wl_egl.get_size() != (w, h) {
                wl_egl.resize(w, h, 0, 0);
            }
            return Ok(false);
        }
        let wl_egl = WlEglSurface::new(wl_surface.id(), w, h).map_err(|e| e.to_string())?;
        let surface = unsafe {
            self.egl.create_window_surface(self.display, self.config, wl_egl.ptr() as egl::NativeWindowType, None)
        }
        .map_err(|e| format!("eglCreateWindowSurface: {e}"))?;
        self.egl
            .make_current(self.display, Some(surface), Some(surface), Some(self.context))
            .map_err(|e| format!("eglMakeCurrent: {e}"))?;
        // o ritmo vem dos frame callbacks do Wayland; o swap nunca bloqueia
        let _ = self.egl.swap_interval(self.display, 0);
        self.surface = Some((surface, wl_egl));
        Ok(true)
    }

    pub fn gl(&self) -> glow::Context {
        unsafe {
            glow::Context::from_loader_function(|name| {
                self.egl.get_proc_address(name).map(|f| f as *const c_void).unwrap_or(std::ptr::null())
            })
        }
    }

    pub fn swap(&self) {
        if let Some((s, _)) = &self.surface {
            let _ = self.egl.swap_buffers(self.display, *s);
        }
    }
}

impl Drop for Egl {
    fn drop(&mut self) {
        let _ = self.egl.make_current(self.display, None, None, None);
        if let Some((s, _)) = self.surface.take() {
            let _ = self.egl.destroy_surface(self.display, s);
        }
        let _ = self.egl.destroy_context(self.display, self.context);
        let _ = self.egl.terminate(self.display);
    }
}

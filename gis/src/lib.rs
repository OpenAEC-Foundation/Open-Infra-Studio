#[cfg(not(target_os = "macos"))]
engine::ocs_plugin_api::export_plugin!(engine::OpenInfra);

#[cfg(target_os = "macos")]
mod macos_plugin {
    use engine::ocs_plugin_api;

    #[no_mangle]
    pub extern "C" fn ocs_plugin_api_version() -> u32 {
        ocs_plugin_api::API_VERSION
    }

    #[no_mangle]
    pub extern "C" fn ocs_plugin_run(socket: *const std::os::raw::c_char) -> i32 {
        if socket.is_null() {
            return 2;
        }
        let socket = unsafe { std::ffi::CStr::from_ptr(socket) }.to_string_lossy().into_owned();
        match std::panic::catch_unwind(|| engine::ui::run_macos_plugin(socket)) {
            Ok(Ok(())) => 0,
            Ok(Err(e)) => {
                eprintln!("[plugin] {e}");
                1
            }
            Err(_) => 2,
        }
    }

    #[no_mangle]
    pub extern "C" fn ocs_plugin_register() -> *mut Box<dyn ocs_plugin_api::host::BuiltinPlugin> {
        Box::into_raw(Box::new(Box::new(engine::OpenInfra)))
    }
}

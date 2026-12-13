//! JNI boundary. Java serializes service lifetimes on one background executor.
use crate::{catalog, server::Server};
use anyhow::{Context, Result};
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JObject, JString, JValue},
};
use serde_json::Value;
use std::sync::{Mutex, OnceLock};

static SERVER: Mutex<Option<Server>> = Mutex::new(None);
// A process-wide application context, never an Activity or Service.
static PLAYER: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

fn serve(env: &mut JNIEnv, service: JObject, player: JObject) -> Result<()> {
    if PLAYER.get().is_none() {
        let _ = PLAYER.set((env.get_java_vm()?, env.new_global_ref(player)?));
    }
    let server = Server::bind(7000, String::new())?;
    *SERVER.lock().unwrap() = Some(server.clone());
    // A stop may have arrived while binding. Publish the handle before checking.
    let result = match env
        .call_method(service, "ready", "()Z", &[])
        .and_then(|v| v.z())
    {
        Ok(true) => server.serve(),
        Ok(false) => Ok(()),
        Err(error) => Err(error.into()),
    };
    SERVER.lock().unwrap().take();
    result
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_local_streameast_HelperService_runServer(
    mut env: JNIEnv,
    service: JObject,
    player: JObject,
) {
    if let Err(error) = serve(&mut env, service, player) {
        let _ = env.throw_new("java/io/IOException", error.to_string());
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_local_streameast_HelperService_stopServer(
    _env: JNIEnv,
    _service: JObject,
) {
    if let Some(server) = SERVER.lock().unwrap().as_ref() {
        server.shutdown();
    }
}

pub fn run_player(library: &str, config: &Value, origin: &str) -> Result<Option<String>> {
    let (vm, player) = PLAYER.get().context("Android player unavailable")?;
    let mut env = vm.attach_current_thread()?;
    env.with_local_frame(5, |env| {
        let script = env.new_string(library)?;
        let config = env.new_string(config.to_string())?;
        let origin = env.new_string(origin)?;
        let agent = env.new_string(catalog::AGENT)?;
        let result = env.call_method(
            player,
            "resolve",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;J)Ljava/lang/String;",
            &[
                JValue::Object(&script),
                JValue::Object(&config),
                JValue::Object(&origin),
                JValue::Object(&agent),
                JValue::Long(catalog::SOCKET_TIMEOUT.as_millis() as i64),
            ],
        )?.l()?;
        if result.is_null() {
            anyhow::bail!("Android player failed");
        }
        let url: String = env.get_string(&JString::from(result))?.into();
        Ok((!url.is_empty()).then_some(url))
    })
}

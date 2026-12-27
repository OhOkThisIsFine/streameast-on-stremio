//! JNI boundary. Java serializes service lifetimes on one background executor.
use crate::{
    catalog,
    provider::{PlaylistReader, PlaylistUrl},
    server::Server,
};
use anyhow::{Context, Result};
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JByteArray, JObject, JString, JValue},
    sys::jint,
};
use serde_json::Value;
use std::sync::{Mutex, OnceLock};

static SERVER: Mutex<Option<Server>> = Mutex::new(None);
// A process-wide application context, never an Activity or Service.
static PLAYER: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

fn serve(env: &mut JNIEnv, service: JObject, player: JObject, port: jint) -> Result<()> {
    if PLAYER.get().is_none() {
        let _ = PLAYER.set((env.get_java_vm()?, env.new_global_ref(player)?));
    }
    // TVs with AirPlay already listen on 7000. Java remembers the port we get,
    // and the server keeps to fixed alternatives so the installed URL survives.
    let server = Server::bind_worker(u16::try_from(port)?, true, String::new())?
        .with_background_catalog()
        .with_lazy_live_sources();
    *SERVER.lock().unwrap() = Some(server.clone());
    // A stop may have arrived while binding. Publish the handle before checking.
    let result = match env
        .call_method(
            service,
            "ready",
            "(I)Z",
            &[JValue::Int(server.port().into())],
        )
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
    port: jint,
) {
    if let Err(error) = serve(&mut env, service, player, port) {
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

pub(crate) fn has_player() -> bool {
    PLAYER.get().is_some()
}

pub(crate) fn phone_card(sport: &str, status: &str, name: &str) -> Result<Option<String>> {
    let Some((vm, player)) = PLAYER.get() else {
        return Ok(None);
    };
    let mut env = vm.attach_current_thread()?;
    env.with_local_frame(4, |env| {
        let sport = env.new_string(sport)?;
        let status = env.new_string(status)?;
        let name = env.new_string(name)?;
        let image = env
            .call_method(
                player,
                "phoneCard",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[
                    JValue::Object(&sport),
                    JValue::Object(&status),
                    JValue::Object(&name),
                ],
            )?
            .l()?;
        if image.is_null() {
            return Ok(None);
        }
        Ok(Some(env.get_string(&JString::from(image))?.into()))
    })
}

pub(crate) fn poster(sport: &str, status: &str, name: &str) -> Result<Vec<u8>> {
    let (vm, player) = PLAYER.get().context("Android player unavailable")?;
    let mut env = vm.attach_current_thread()?;
    env.with_local_frame(4, |env| {
        let label = env.new_string(format!("{sport}  ·  {status}"))?;
        let title = env.new_string(name)?;
        let bytes = env
            .call_method(
                player,
                "poster",
                "(Ljava/lang/String;Ljava/lang/String;)[B",
                &[JValue::Object(&label), JValue::Object(&title)],
            )?
            .l()?;
        Ok(env.convert_byte_array(JByteArray::from(bytes))?)
    })
}

struct Session(GlobalRef);

impl Drop for Session {
    fn drop(&mut self) {
        if let Some((vm, _)) = PLAYER.get()
            && let Ok(mut env) = vm.attach_current_thread()
        {
            let _ = env.call_method(&self.0, "close", "()V", &[]);
        }
    }
}

impl PlaylistReader for Session {
    fn read(&self, url: &str, master: bool) -> Result<Vec<u8>> {
        let (vm, _) = PLAYER.get().context("Android player unavailable")?;
        let mut env = vm.attach_current_thread()?;
        env.with_local_frame(2, |env| {
            let address = env.new_string(url)?;
            let data = env
                .call_method(
                    &self.0,
                    "playlist",
                    "(Ljava/lang/String;Z)Ljava/lang/String;",
                    &[JValue::Object(&address), JValue::Bool(master.into())],
                )?
                .l()?;
            if data.is_null() {
                crate::diagnostics::report("Player playlist failed", url);
                anyhow::bail!("Player playlist failed");
            }
            let text: String = env.get_string(&JString::from(data))?.into();
            Ok(text.into_bytes())
        })
    }
}

pub fn run_player(library: &str, config: &Value, origin: &str) -> Result<Option<PlaylistUrl>> {
    let (vm, player) = PLAYER.get().context("Android player unavailable")?;
    let mut env = vm.attach_current_thread()?;
    env.with_local_frame(6, |env| {
        let script = env.new_string(format!("{}\n{}", include_str!("../android/player.js"), library))?;
        let config = env.new_string(config.to_string())?;
        let origin = env.new_string(origin)?;
        let agent = env.new_string(catalog::AGENT)?;
        let result = env.call_method(
            player,
            "resolve",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;J)Llocal/streameast/Player$Session;",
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
        let reader = Session(env.new_global_ref(&result)?);
        let address = env.get_field(&result, "url", "Ljava/lang/String;")?.l()?;
        let address: String = env.get_string(&JString::from(address))?.into();
        Ok(Some(PlaylistUrl { reader: Some(std::sync::Arc::new(reader)), ..address.into() }))
    })
}

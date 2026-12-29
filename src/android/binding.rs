// Copyright 2020-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0
// SPDX-License-Identifier: MIT

use http::{
  Request,
  header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue},
};
pub use jni::{
  self, Env, EnvUnowned, JValue, Outcome,
  errors::{Error as JniError, Result as JniResult},
  jni_sig, jni_str,
  objects::{Global, JClass, JMap, JObject, JString, Reference},
  sys::{jboolean, jint, jobject, jstring},
};
pub use ndk;
use ndk::looper::{FdEvent, ThreadLooper};
use std::os::fd::{AsFd, AsRawFd};

use super::{
  ASSET_LOADER_DOMAIN, CUSTOM_PROTOCOL_HOSTS, EVAL_CALLBACKS, IPC, ON_LOAD_HANDLER,
  PERMISSION_HANDLER, REQUEST_HANDLER, TITLE_CHANGE_HANDLER, URL_LOADING_OVERRIDE,
  main_pipe::{MAIN_PIPE, MainPipe},
};

use crate::{PageLoadEvent, PermissionKind, PermissionResponse};

#[macro_export]
macro_rules! android_binding {
  ($domain:ident, $package:ident) => {
    ::wry::android_binding!($domain, $package, ::wry)
  };
  // use imported `android_setup` just to force the import path to use `wry::{}`
  // as the macro breaks without braces
  ($domain:ident, $package:ident, $wry:path) => {{
    use $wry::{android_setup as _, prelude::*};

    android_fn!($domain, $package, Rust, onFirstActivityCreateWry, []);
    android_fn!(
      $domain,
      $package,
      Rust,
      onWebviewDestroy,
      [JObject, JString]
    );

    android_fn!(
      $domain,
      $package,
      Rust,
      handleRequest,
      [JString, JObject, jboolean],
      jobject
    );
    android_fn!(
      $domain,
      $package,
      Rust,
      assetLoaderDomain,
      [JString],
      jstring
    );
    android_fn!(
      $domain,
      $package,
      Rust,
      customProtocolHosts,
      [JString],
      jobject
    );
    android_fn!(
      $domain,
      $package,
      Rust,
      shouldOverride,
      [JString, JString],
      jboolean
    );
    android_fn!($domain, $package, Rust, onEval, [JString, jint, JString]);
    android_fn!($domain, $package, Rust, onPageLoading, [JString, JString]);
    android_fn!($domain, $package, Rust, onPageLoaded, [JString, JString]);
    android_fn!($domain, $package, Rust, ipc, [JString, JString, JString]);
    android_fn!(
      $domain,
      $package,
      Rust,
      handleReceivedTitle,
      [JString, JString],
    );
    android_fn!(
      $domain,
      $package,
      RustWebChromeClient,
      onPermissionRequestNative,
      [JString, JString],
      jint
    );
    android_fn!(
      $domain,
      $package,
      RustWebChromeClient,
      onGeolocationPermissionRequestNative,
      [JString, JString],
      jboolean
    );
  }};
}

fn handle_request(
  env: &mut Env<'_>,
  webview_id: JString<'_>,
  request: JObject<'_>,
  is_document_start_script_enabled: jboolean,
) -> JniResult<jobject> {
  let webview_id = webview_id.try_to_string(env)?;
  let webview_id = webview_id.as_str();

  let Some(handler) = REQUEST_HANDLER
    .lock()
    .unwrap()
    .get(webview_id)
    .map(|handler| handler.handler.clone())
  else {
    return Ok(*JObject::null());
  };

  #[cfg(feature = "tracing")]
  let span =
    tracing::info_span!(parent: None, "wry::custom_protocol::handle", uri = tracing::field::Empty)
      .entered();

  let mut request_builder = Request::builder();

  let uri = env
    .call_method(&request, jni_str!("getUrl"), jni_sig!("()Landroid/net/Uri;"), &[])?
    .l()?;
  let url = env
    .call_method(&uri, jni_str!("toString"), jni_sig!("()Ljava/lang/String;"), &[])?
    .l()?;
  let url: JString = unsafe { JString::from_raw(env, url.into_raw()) };
  let url = url.try_to_string(env)?;

  #[cfg(feature = "tracing")]
  span.record("uri", &url);

  request_builder = request_builder.uri(&url);

  let method = env
    .call_method(&request, jni_str!("getMethod"), jni_sig!("()Ljava/lang/String;"), &[])?
    .l()?;
  let method: JString = unsafe { JString::from_raw(env, method.into_raw()) };
  let method = method.try_to_string(env)?;
  request_builder = request_builder.method(method.as_str());

  let request_headers = env
    .call_method(
      request,
      jni_str!("getRequestHeaders"),
      jni_sig!("()Ljava/util/Map;"),
      &[],
    )?
    .l()?;
  let request_headers = env.cast_local::<JMap>(request_headers)?;
  let mut iter = request_headers.iter(env)?;
  while let Some(entry) = iter.next(env)? {
    let header = entry.key(env)?;
    let value = entry.value(env)?;
    let header: JString = unsafe { JString::from_raw(env, header.into_raw()) };
    let value: JString = unsafe { JString::from_raw(env, value.into_raw()) };
    let header = header.try_to_string(env)?;
    let value = value.try_to_string(env)?;
    if let (Ok(header), Ok(value)) = (
      HeaderName::from_bytes(header.as_bytes()),
      HeaderValue::from_bytes(value.as_bytes()),
    ) {
      request_builder = request_builder.header(header, value);
    }
  }

  let final_request = match request_builder.body(Vec::new()) {
    Ok(req) => req,
    Err(_e) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to build response: {_e}");
      return Ok(*JObject::null());
    }
  };

  let response = {
    #[cfg(feature = "tracing")]
    let _span = tracing::info_span!("wry::custom_protocol::call_handler").entered();
    handler(
      webview_id,
      final_request,
      is_document_start_script_enabled,
    )
  };
  let Some(response) = response else {
    return Ok(*JObject::null());
  };
  let status = response.status();
  let status_code = status.as_u16() as i32;
  let status_err = if status_code < 100 {
    Some("Status code can't be less than 100")
  } else if status_code > 599 {
    Some("statusCode can't be greater than 599.")
  } else if status_code > 299 && status_code < 400 {
    Some("statusCode can't be in the [300, 399] range.")
  } else {
    None
  };
  if let Some(_err) = status_err {
    #[cfg(feature = "tracing")]
    tracing::warn!("{_err}");
    return Ok(*JObject::null());
  }

  let reason_phrase = status.canonical_reason().unwrap_or("OK");
  let (mime_type, encoding) = if let Some(content_type) = response.headers().get(CONTENT_TYPE) {
    let content_type = content_type.to_str().unwrap().trim();
    let mut s = content_type.split(';');
    let mime_type = s.next().unwrap().trim();
    let mut encoding = None;
    for token in s {
      let token = token.trim();
      if token.starts_with("charset=") {
        encoding.replace(token.split('=').nth(1).unwrap());
        break;
      }
    }
    (
      env.new_string(mime_type)?,
      if let Some(encoding) = encoding {
        env.new_string(encoding)?
      } else {
        JString::default()
      },
    )
  } else {
    (JString::default(), JString::default())
  };

  let headers = response.headers();
  let obj = env.new_object(jni_str!("java/util/HashMap"), jni_sig!("()V"), &[])?;
  let response_headers = {
    let headers_map = env.cast_local::<JMap>(obj)?;
    for (name, value) in headers.iter() {
      // WebResourceResponse will automatically generate Content-Type and
      // Content-Length headers so we should skip them to avoid duplication.
      if name == CONTENT_TYPE || name == CONTENT_LENGTH {
        continue;
      }
      let key = env.new_string(name)?;
      let value = env.new_string(value.to_str().unwrap_or_default())?;
      let key_obj: &JObject = key.as_ref();
      let value_obj: &JObject = value.as_ref();
      headers_map.put(env, key_obj, value_obj)?;
    }
    headers_map
  };

  let bytes = response.body();

  let byte_array_input_stream = env.find_class(jni_str!("java/io/ByteArrayInputStream"))?;
  let byte_array = env.byte_array_from_slice(bytes)?;
  let stream = env.new_object(
    byte_array_input_stream,
    jni_sig!("([B)V"),
    &[JValue::Object(&byte_array)],
  )?;

  let reason_phrase = env.new_string(reason_phrase)?;

  let web_resource_response_class =
    env.find_class(jni_str!("android/webkit/WebResourceResponse"))?;
  let web_resource_response = env.new_object(
        web_resource_response_class,
        jni_sig!("(Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;Ljava/util/Map;Ljava/io/InputStream;)V"),
        &[
          JValue::Object(&mime_type),
          JValue::Object(&encoding),
          JValue::from(status_code),
          JValue::Object(&reason_phrase),
          JValue::Object(&response_headers),
          JValue::Object(&stream),
        ],
      )?;

  Ok(*web_resource_response)
}

#[allow(non_snake_case)]
pub unsafe fn onFirstActivityCreateWry(env: &mut Env<'_>, _: JClass) -> JniResult<()> {
  let mut main_pipe = MainPipe { env };

  let looper = ThreadLooper::for_thread().unwrap();

  looper
    .add_fd_with_callback(MAIN_PIPE[0].as_fd(), FdEvent::INPUT, move |fd, _event| {
      let mut buf = [0u8];
      if libc::read(fd.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len())
        == buf.len() as libc::ssize_t
      {
        // unregister itself on errors
        main_pipe.recv().is_ok()
      } else {
        // unregister itself
        false
      }
    })
    .unwrap();
  Ok(())
}

#[allow(non_snake_case)]
pub unsafe fn onWebviewDestroy(
  env: &mut Env<'_>,
  _: JClass,
  activity: JObject,
  webview_id: JString,
) -> JniResult<()> {
  let activity_id = env
    .call_method(&activity, jni_str!("getId"), jni_sig!("()I"), &[])
    .unwrap()
    .i()
    .unwrap();

  let webview_id = webview_id.try_to_string(env).unwrap();

  let is_changing_configurations = env
    .call_method(
      &activity,
      jni_str!("isChangingConfigurations"),
      jni_sig!("()Z"),
      &[],
    )
    .unwrap()
    .z()
    .unwrap();

  super::MainPipe::send(
    activity_id,
    super::WebViewMessage::OnDestroy {
      activity_id,
      webview_id,
      is_changing_configurations,
    },
  );
  Ok(())
}

#[allow(non_snake_case)]
pub unsafe fn handleRequest(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  request: JObject,
  is_document_start_script_enabled: jboolean,
) -> JniResult<jobject> {
  match handle_request(
    env,
    webview_id,
    request,
    is_document_start_script_enabled,
  ) {
    Ok(response) => Ok(response),
    Err(_e) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to handle request: {_e}");
      Ok(JObject::null().as_raw())
    }
  }
}

#[allow(non_snake_case)]
pub unsafe fn shouldOverride(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  url: JString,
) -> JniResult<jboolean> {
  match url.try_to_string(env) {
    Ok(url) => {
      let Ok(webview_id) = webview_id.try_to_string(env) else {
        return Ok(false);
      };

      Ok(
        URL_LOADING_OVERRIDE
          .lock()
          .unwrap()
          .get(webview_id.as_str())
          // We negate the result of the function because the logic for the android
          // client is different from how the navigation_handler is defined.
          //
          // https://developer.android.com/reference/android/webkit/WebViewClient#shouldOverrideUrlLoading(android.webkit.WebView,%20android.webkit.WebResourceRequest)
          .map(|f| !(f.handler)(url))
          .unwrap_or_default(),
      )
    }
    Err(_e) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to parse JString: {_e}");
      Ok(false)
    }
  }
}

#[allow(non_snake_case)]
pub unsafe fn onEval(
  env: &mut Env<'_>,
  _: JClass,
  _webview_id: JString,
  id: jint,
  result: JString,
) -> JniResult<()> {
  match result.try_to_string(env) {
    Ok(result) => {
      if let Some(cb) = EVAL_CALLBACKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .remove(&id)
      {
        cb(result);
      }
    }
    Err(_e) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to parse JString: {_e}");
    }
  }
  Ok(())
}

pub unsafe fn ipc(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  url: JString,
  body: JString,
) -> JniResult<()> {
  match (
    url.try_to_string(env),
    body.try_to_string(env),
    webview_id.try_to_string(env),
  ) {
    (Ok(url), Ok(body), Ok(webview_id)) => {
      #[cfg(feature = "tracing")]
      let _span = tracing::info_span!(parent: None, "wry::ipc::handle").entered();

      let url = url.to_string_lossy().to_string();
      let body = body.to_string_lossy().to_string();
      let webview_id = webview_id.to_string_lossy().to_string();
      if let Some(ipc) = IPC.lock().unwrap().get(&webview_id) {
        match Request::builder().uri(url).body(body) {
          Ok(request) => (ipc.handler)(request),
          Err(_error) => {
            #[cfg(feature = "tracing")]
            tracing::warn!("WebView received invalid IPC request: {_error}")
          }
        }
      }
    }
    (Err(_e), _, _) | (_, Err(_e), _) | (_, _, Err(_e)) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to parse JString: {_e}")
    }
  }
  Ok(())
}

#[allow(non_snake_case)]
pub unsafe fn handleReceivedTitle(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  title: JString,
) -> JniResult<()> {
  match (title.try_to_string(env), webview_id.try_to_string(env)) {
    (Ok(title), Ok(webview_id)) => {
      if let Some(title_handler) = TITLE_CHANGE_HANDLER.lock().unwrap().get(&webview_id) {
        (title_handler.handler)(title)
      }
    }
    (Err(_e), _) | (_, Err(_e)) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to parse JString: {_e}")
    }
  }
  Ok(())
}

#[allow(non_snake_case)]
pub unsafe fn assetLoaderDomain(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
) -> JniResult<jstring> {
  fn asset_loader_domain_inner(env: &mut Env<'_>, webview_id: JString) -> Option<jstring> {
    let webview_id = webview_id.try_to_string(env).ok()?;
    let asset_loader_domain = ASSET_LOADER_DOMAIN.lock().unwrap();
    let domain = asset_loader_domain.get(&webview_id)?;
    Some(env.new_string(domain).unwrap().as_raw())
  }
  Ok(asset_loader_domain_inner(env, webview_id).unwrap_or_else(|| JObject::null().as_raw()))
}

#[allow(non_snake_case)]
pub unsafe fn customProtocolHosts(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
) -> JniResult<jobject> {
  fn custom_protocol_hosts_inner(env: &mut Env<'_>, webview_id: JString) -> Option<jobject> {
    let webview_id = webview_id.try_to_string(env).ok()?;
    let custom_protocol_hosts = CUSTOM_PROTOCOL_HOSTS.lock().unwrap();
    let hosts = custom_protocol_hosts.get(&webview_id)?;
    let array = env
      .new_object_array(
        hosts.len() as jint,
        jni_str!("java/lang/String"),
        JObject::null(),
      )
      .ok()?;
    for (i, host) in hosts.iter().enumerate() {
      let host = env.new_string(host).ok()?;
      env.set_object_array_element(&array, i, host).ok()?;
    }
    Some(array.as_raw())
  }
  Ok(custom_protocol_hosts_inner(env, webview_id).unwrap_or_else(|| JObject::null().as_raw()))
}

#[allow(non_snake_case)]
pub unsafe fn onPageLoading(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  url: JString,
) -> JniResult<()> {
  match (url.try_to_string(env), webview_id.try_to_string(env)) {
    (Ok(url), Ok(webview_id)) => {
      if let Some(on_load) = ON_LOAD_HANDLER.lock().unwrap().get(&webview_id) {
        (on_load.handler)(PageLoadEvent::Started, url)
      }
    }
    (Err(_e), _) | (_, Err(_e)) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to parse JString: {_e}")
    }
  }
  Ok(())
}

#[allow(non_snake_case)]
pub unsafe fn onPageLoaded(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  url: JString,
) -> JniResult<()> {
  match (url.try_to_string(env), webview_id.try_to_string(env)) {
    (Ok(url), Ok(webview_id)) => {
      if let Some(on_load) = ON_LOAD_HANDLER.lock().unwrap().get(&webview_id) {
        (on_load.handler)(PageLoadEvent::Finished, url)
      }
    }
    (Err(_e), _) | (_, Err(_e)) => {
      #[cfg(feature = "tracing")]
      tracing::warn!("Failed to parse JString: {_e}")
    }
  }
  Ok(())
}

const ANDROID_PERMISSION_REQUEST_DEFAULT: jint = 0;
const ANDROID_PERMISSION_REQUEST_ALLOW: jint = 1;
const ANDROID_PERMISSION_REQUEST_DENY: jint = 2;

/// Returns `ANDROID_PERMISSION_REQUEST_DEFAULT | ANDROID_PERMISSION_REQUEST_ALLOW | ANDROID_PERMISSION_REQUEST_DENY`
#[allow(non_snake_case)]
pub unsafe fn onPermissionRequestNative(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  resource: JString,
) -> JniResult<jint> {
  let Ok(webview_id) = webview_id.try_to_string(env) else {
    return Ok(ANDROID_PERMISSION_REQUEST_DEFAULT);
  };
  let permission_handlers = PERMISSION_HANDLER.lock().unwrap();
  let Some(handler) = permission_handlers.get(webview_id.as_str()) else {
    return Ok(ANDROID_PERMISSION_REQUEST_DEFAULT);
  };

  let Ok(resource_str) = resource.try_to_string(env) else {
    return Ok(ANDROID_PERMISSION_REQUEST_DEFAULT);
  };
  let resource_str = resource_str.as_str();

  let kind = match resource_str {
    "android.webkit.resource.AUDIO_CAPTURE" => PermissionKind::Microphone,
    "android.webkit.resource.VIDEO_CAPTURE" => PermissionKind::Camera,
    "android.webkit.resource.PROTECTED_MEDIA_ID" => PermissionKind::MediaKeySystemAccess,
    "android.webkit.resource.MIDI_SYSEX" => PermissionKind::Midi,
    _ => PermissionKind::Other,
  };

  Ok(match (handler.handler)(kind) {
    PermissionResponse::Default => ANDROID_PERMISSION_REQUEST_DEFAULT,
    PermissionResponse::Allow => ANDROID_PERMISSION_REQUEST_ALLOW,
    PermissionResponse::Deny => ANDROID_PERMISSION_REQUEST_DENY,
  })
}

/// Returns true to deny geolocation.
///
/// Returns false to let Kotlin continue with Android's normal runtime permission flow.
#[allow(non_snake_case)]
pub unsafe fn onGeolocationPermissionRequestNative(
  env: &mut Env<'_>,
  _: JClass,
  webview_id: JString,
  _origin: JString,
) -> JniResult<jboolean> {
  let Ok(webview_id) = webview_id.try_to_string(env) else {
    return Ok(false);
  };
  let permission_handlers = PERMISSION_HANDLER.lock().unwrap();
  let Some(handler) = permission_handlers.get(webview_id.as_str()) else {
    return Ok(false);
  };

  Ok(matches!(
    (handler.handler)(PermissionKind::Geolocation),
    PermissionResponse::Deny
  ))
}

//! Request construction shared by the browser UI and executable WASM tests.
use crate::api::client::Api;
use gloo_net::http::Request;
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

#[cfg_attr(not(feature = "demo"), wasm_bindgen(module = "/web/http.mjs"))]
#[cfg_attr(feature = "demo", wasm_bindgen(module = "/web/generated/demo.js"))]
extern "C" {
    #[wasm_bindgen(js_name = startRequest)]
    fn start_request(
        request: web_sys::Request,
        milliseconds: u32,
        on_headers: &js_sys::Function,
        download: bool,
    ) -> JsValue;
    #[wasm_bindgen(js_name = saveDownload, catch)]
    fn save_download(result: &JsValue, filename: &str) -> Result<(), JsValue>;
    #[wasm_bindgen(js_name = requestPromise)]
    fn request_promise(request: &JsValue) -> js_sys::Promise;
    #[wasm_bindgen(js_name = cancelRequest)]
    fn cancel_request(request: &JsValue);
}

struct Pending(JsValue);
impl Drop for Pending {
    fn drop(&mut self) {
        cancel_request(&self.0);
    }
}

/// A completely received HTTP response; no unbounded body read remains.
#[derive(serde::Deserialize)]
pub struct Received {
    /// HTTP status, available even when application JSON is invalid.
    pub status: u16,
    /// Optional optimistic concurrency revision.
    pub etag: Option<String>,
    /// Response body, decoded only after session status is processed.
    pub body: String,
}

/// Bound reads to 15 seconds and operations to 60; never automatically retry writes.
pub async fn send(
    request: Request,
    on_headers: impl FnMut(u16) + 'static,
) -> Result<Received, String> {
    let read = matches!(request.method().as_str(), "GET" | "HEAD");
    let on_headers = Closure::wrap(Box::new(on_headers) as Box<dyn FnMut(u16)>);
    let pending = Pending(start_request(
        request.into(),
        if read { 15_000 } else { 60_000 },
        on_headers.as_ref().unchecked_ref(),
        false,
    ));
    let value = wasm_bindgen_futures::JsFuture::from(request_promise(&pending.0)).await.map_err(|_| {
        if read {
            leptos_i18n::td_string!(crate::localization::current_locale(), ui.the_request_failed_or_timed_out_try_again).to_owned()
        } else {
            leptos_i18n::td_string!(crate::localization::current_locale(), ui.the_request_failed_or_timed_out_its_outcome_is_unconfirmed_refresh_the_saved_sta).to_owned()
        }
    })?;
    let json = js_sys::JSON::stringify(&value)
        .ok()
        .and_then(|v| v.as_string())
        .ok_or(leptos_i18n::td_string!(
            crate::localization::current_locale(),
            ui.invalid_transport_response
        ))?;
    serde_json::from_str(&json).map_err(|_| {
        leptos_i18n::td_string!(
            crate::localization::current_locale(),
            ui.invalid_transport_response
        )
        .into()
    })
}

/// Reject broken success payloads rather than interpreting them as empty saved data.
pub fn decode(status: u16, body: &str) -> Result<Value, String> {
    if status == 204 && body.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(body).map_err(|_| {
        leptos_i18n::td_string!(
            crate::localization::current_locale(),
            ui.the_server_returned_an_invalid_json_response_refresh_before_retrying_an_operatio
        )
        .into()
    })
}

/// Launch retries retain the reviewed body and caller-scoped idempotency key.
pub fn launch_request(
    path: &str,
    token: &str,
    key: &str,
    value: &Value,
) -> Result<Request, String> {
    let request = resource_request("POST", path, token, Some(value), None)?;
    request.headers().set("idempotency-key", key);
    Ok(request)
}

/// A missing payload means no body, including for GET/HEAD where Fetch forbids one.
pub fn resource_request(
    method: &str,
    path: &str,
    token: &str,
    value: Option<&Value>,
    revision: Option<&str>,
) -> Result<Request, String> {
    let mut builder = match method {
        "GET" => Request::get(path),
        "HEAD" => Request::get(path).method("HEAD".parse().map_err(|_| {
            leptos_i18n::td_string!(
                crate::localization::current_locale(),
                ui.invalid_request_method
            )
        })?),
        "POST" => Request::post(path),
        "PUT" => Request::put(path),
        "DELETE" => Request::delete(path),
        _ => {
            return Err(leptos_i18n::td_string!(
                crate::localization::current_locale(),
                ui.unsupported_request_method
            )
            .into());
        }
    }
    .header("x-ruphish-client", "browser")
    .header("accept", "application/json")
    .header("x-csrf-token", token);
    if let Some(revision) = revision {
        builder = builder.header("if-match", revision);
    }
    let request = if let Some(value) = value {
        builder.json(value)
    } else {
        builder.build()
    };
    request.map_err(|_| {
        leptos_i18n::td_string!(
            crate::localization::current_locale(),
            messages.cannot_prepare_method_request,
            method = method.to_owned()
        )
    })
}

/// A bounded binary transfer; callers process session/error status before saving it.
pub async fn download(
    request: Request,
    on_headers: impl FnMut(u16) + 'static,
) -> Result<(Received, JsValue), String> {
    let on_headers = Closure::wrap(Box::new(on_headers) as Box<dyn FnMut(u16)>);
    let pending = Pending(start_request(
        request.into(),
        60_000,
        on_headers.as_ref().unchecked_ref(),
        true,
    ));
    let value = wasm_bindgen_futures::JsFuture::from(request_promise(&pending.0))
        .await
        .map_err(|_| {
            leptos_i18n::td_string!(
                crate::localization::current_locale(),
                ui.the_export_failed_or_timed_out_narrow_the_filters_and_try_again
            )
        })?;
    let serialized = js_sys::JSON::stringify(&value)
        .ok()
        .and_then(|v| v.as_string())
        .ok_or(leptos_i18n::td_string!(
            crate::localization::current_locale(),
            ui.invalid_export_response
        ))?;
    let received = serde_json::from_str(&serialized).map_err(|_| {
        leptos_i18n::td_string!(
            crate::localization::current_locale(),
            ui.invalid_export_response
        )
    })?;
    Ok((received, value))
}
/// Save a completed successful transfer through the native browser download workflow.
pub fn save_file(value: &JsValue, filename: &str) -> Result<(), String> {
    save_download(value, filename).map_err(|_| {
        leptos_i18n::td_string!(
            crate::localization::current_locale(),
            ui.the_browser_could_not_save_this_export
        )
        .into()
    })
}

/// Download a UTF-8 recipient CSV sample through the browser's native save workflow.
pub fn download_recipient_template() -> Result<(), String> {
    let create = || -> Result<JsValue, JsValue> {
        let parts = js_sys::Array::new();
        parts.push(&js_sys::Uint8Array::from(
            include_bytes!("../../assets/recipient-template.csv").as_slice(),
        ));
        let options = web_sys::BlobPropertyBag::new();
        options.set_type("text/csv;charset=utf-8");
        let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)?;
        let result = js_sys::Object::new();
        js_sys::Reflect::set(&result, &JsValue::from_str("file"), &blob)?;
        Ok(result.into())
    };
    let value = create().map_err(|_| {
        leptos_i18n::td_string!(
            crate::localization::current_locale(),
            ui.the_browser_could_not_save_this_export
        )
        .to_owned()
    })?;
    save_file(&value, "recipient-template.csv")
}

/// Parse a filename out of a `Content-Disposition: attachment; filename="..."`
/// header value. Pure and native-testable on purpose.
pub(crate) fn filename_from_content_disposition(header: &str) -> Option<String> {
    let marker = "filename=\"";
    let start = header.find(marker)? + marker.len();
    let rest = &header[start..];
    let end = rest.find('"')?;
    let name = &rest[..end];
    (!name.is_empty()).then(|| name.to_owned())
}

/// Download a saved recipient group's recipients as a CSV file.
///
/// On success, triggers a browser file-save but with the
/// response bytes used as-is (already correctly-escaped, formula-protected
/// CSV from the server) rather than re-serializing anything client-side.
pub(crate) async fn download_group_csv(
    api: Api,
    token: &str,
    id: i64,
    fallback_name: &str,
) -> Result<(), String> {
    let window = web_sys::window().ok_or_else(|| "Browser window unavailable".to_owned())?;

    let init = web_sys::RequestInit::new();
    init.set_method("GET");
    init.set_headers(&{
        let headers =
            web_sys::Headers::new().map_err(|_| "Could not build request headers".to_owned())?;
        headers
            .set("Authorization", &format!("Bearer {token}"))
            .map_err(|_| "Could not set the Authorization header".to_owned())?;
        JsValue::from(headers)
    });

    let request =
        web_sys::Request::new_with_str_and_init(&format!("/api/groups/{id}/download"), &init)
            .map_err(|_| "Could not build the download request".to_owned())?;

    let response_value = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|_| "The download request failed to reach the server".to_owned())?;
    let response: web_sys::Response = response_value
        .dyn_into()
        .map_err(|_| "Unexpected response from the server".to_owned())?;

    if !response.ok() {
        // Mirror the JSON-error shape the rest of the UI expects where possible;
        // fall back to a generic message rather than guessing at a body format.
        return Err(match response.status() {
            401 => "Sign in again to download this group.".to_owned(),
            403 => "You don't have permission to download this group.".to_owned(),
            404 => "This group no longer exists.".to_owned(),
            _ => format!("The download failed ({})", response.status()),
        });
    }

    let disposition = response.headers().get("content-disposition").ok().flatten();
    let filename = disposition
        .as_deref()
        .and_then(filename_from_content_disposition)
        .unwrap_or_else(|| format!("{fallback_name}.csv"));

    let buffer_value = JsFuture::from(
        response
            .array_buffer()
            .map_err(|_| "Could not read the downloaded file".to_owned())?,
    )
    .await
    .map_err(|_| "Could not read the downloaded file".to_owned())?;
    let bytes = js_sys::Uint8Array::new(&buffer_value).to_vec();

    save_bytes_as_file(&bytes, &filename, "text/csv;charset=utf-8")
}

/// Shared browser "save these bytes as a file" primitive
///
/// `content_editor::download_template` should be updated to call this with
/// `"application/json;charset=utf-8"` instead of keeping its own copy of the
/// Blob/anchor logic — see the companion diff note in the explainer doc.
pub(crate) fn save_bytes_as_file(
    bytes: &[u8],
    filename: &str,
    mime_type: &str,
) -> Result<(), String> {
    let window = web_sys::window().ok_or_else(|| "Browser window unavailable".to_owned())?;
    let document = window
        .document()
        .ok_or_else(|| "Browser document unavailable".to_owned())?;
    let body = document
        .body()
        .ok_or_else(|| "Browser document has no body".to_owned())?;
    let anchor = document
        .create_element("a")
        .map_err(|_| "Could not start the download".to_owned())?
        .dyn_into::<web_sys::HtmlElement>()
        .map_err(|_| "Could not start the download".to_owned())?;
    anchor
        .set_attribute("download", filename)
        .map_err(|_| "Could not start the download".to_owned())?;
    anchor
        .set_attribute("hidden", "")
        .map_err(|_| "Could not start the download".to_owned())?;

    let parts = js_sys::Array::new();
    parts.push(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime_type);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)
        .map_err(|_| "Could not prepare the file for download".to_owned())?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)
        .map_err(|_| "Could not prepare the file for download".to_owned())?;

    let started = (|| -> Result<(), JsValue> {
        anchor.set_attribute("href", &url)?;
        body.append_child(&anchor)?;
        anchor.click();
        anchor.remove();
        Ok(())
    })();
    if started.is_err() {
        let _ = web_sys::Url::revoke_object_url(&url);
        return Err("Could not start the download".to_owned());
    }

    let cleanup = wasm_bindgen::closure::Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    let _ = window
        .set_timeout_with_callback_and_timeout_and_arguments_0(cleanup.unchecked_ref(), 1_000);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::filename_from_content_disposition;

    #[test]
    fn extracts_quoted_filename_and_ignores_missing_or_malformed_headers() {
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"Q1 2027 Finance Team.csv\""),
            Some("Q1 2027 Finance Team.csv".to_owned())
        );
        assert_eq!(filename_from_content_disposition("attachment"), None);
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"\""),
            None
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename=unquoted.csv"),
            None
        );
    }
}

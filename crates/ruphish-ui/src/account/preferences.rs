//! Account-owned display settings. Only confirmed saves change active presentation.
use crate::api::client::Api;
use crate::localization::Locale;
use crate::localization::use_i18n;
use crate::shared::components::*;
use crate::shared::datetime::browser as browser_datetime;
use crate::shared::display_preferences::DisplayPreferences;
use crate::shared::display_preferences::PreferenceRefresh;
use crate::shared::feedback::Message;
use crate::tr;
use crate::trs;
use leptos::prelude::*;
use leptos::task::spawn_local_scoped_with_cancellation as spawn_local;
use leptos_i18n::Locale as _;
use ruphish_contracts::auth::{PreferenceUpdate, Preferences};
use ruphish_domain::datetime;

fn optional(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[component]
pub(crate) fn DisplayPreferencesForm(api: Api, token: String) -> impl IntoView {
    let i18n = use_i18n();
    let state = expect_context::<DisplayPreferences>();
    let read = expect_context::<PreferenceRefresh>();
    let saved = state.value.get_untracked();
    let baseline = RwSignal::new(PreferenceUpdate::from(saved.clone()));
    let language = RwSignal::new(saved.language.unwrap_or_default());
    let format = RwSignal::new(saved.format_locale.unwrap_or_default());
    let zone = RwSignal::new(saved.time_zone.unwrap_or_default());
    let show_offset = RwSignal::new(saved.show_utc_offset);
    let busy = RwSignal::new(false);
    let token = StoredValue::new(token);
    let message = Message::new(String::new());
    let browser_language = crate::localization::browser_locale();
    let browser_format =
        StoredValue::new(browser_datetime::browser_format_locale().unwrap_or_else(|_| "en".into()));
    let browser_zone =
        StoredValue::new(datetime::zone_name(&browser_datetime::detected_zone()).to_owned());
    let preview_instant = StoredValue::new(datetime::now());
    let sample = move || {
        let selected_zone = datetime::display_zone(
            optional(zone.get()).as_deref(),
            Some(&browser_zone.get_value()),
        );
        crate::shared::datetime::Label::at(preview_instant.get_value(), &selected_zone)
            .with_offset(show_offset.get())
    };
    let browser_format_name = Signal::derive(move || {
        browser_datetime::format_locale_name(
            i18n.get_locale().as_str(),
            &browser_format.get_value(),
        )
        .unwrap_or_else(|_| browser_format.get_value())
    });
    let zone_choices = StoredValue::new(
        datetime::available_zones()
            .into_iter()
            .filter_map(|name| {
                datetime::named_zone(&name).ok().map(|zone| {
                    let offset = preview_instant
                        .get_value()
                        .to_zoned_datetime(zone)
                        .strftime("UTC%:z")
                        .to_string();
                    let label = format!("{} ({offset})", name.replace('_', " "));
                    (name, label)
                })
            })
            .collect::<Vec<_>>(),
    );
    let format_options = Memo::new(move |_| {
        let mut choices = vec![(
            String::new(),
            leptos_i18n::t_string!(i18n, preferences.browser_default).to_owned(),
        )];
        choices.extend(browser_datetime::format_locale_options(
            i18n.get_locale().as_str(),
            &format.get(),
            sample(),
        ));
        choices
    });
    let zone_options = Signal::derive(move || {
        let mut choices = vec![(
            String::new(),
            leptos_i18n::t_string!(i18n, preferences.browser_default).to_owned(),
        )];
        choices.extend(zone_choices.get_value());
        choices
    });
    let draft = move || PreferenceUpdate {
        language: optional(language.get()),
        format_locale: optional(format.get()),
        time_zone: optional(zone.get()),
        show_utc_offset: show_offset.get(),
    };
    // A clean form follows confirmed external changes; unsaved input stays local.
    Effect::new(move |_| {
        let value = state.value.get();
        if !busy.get() && untrack(draft) == baseline.get_untracked() {
            language.set(value.language.clone().unwrap_or_default());
            format.set(value.format_locale.clone().unwrap_or_default());
            zone.set(value.time_zone.clone().unwrap_or_default());
            show_offset.set(value.show_utc_offset);
            baseline.set(value.into());
        }
    });
    crate::shared::navigation::protect_draft(move || busy.get() || draft() != baseline.get());
    let validation = FormValidation::new(move || {
        let domain = ruphish_domain::account::preferences::Preferences::from(draft());
        let mut report = domain.validation();
        if domain.format_locale.as_deref().is_some_and(|locale| {
            !browser_datetime::supports_format_locale(locale).unwrap_or(false)
        }) {
            report.reject(
                "format_locale",
                ruphish_domain::validation::Code::Invalid,
                "Unsupported browser locale",
            );
        }
        report
    });
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        message.clear();
        let input = draft();
        if !validation.check() {
            return;
        }
        let ticket = validation.ticket();
        busy.set(true);
        spawn_local(async move {
            let result = api
                .resource_response(
                    "PUT",
                    "/internal/preferences",
                    &token.get_value(),
                    Some(&serde_json::json!(input)),
                    None,
                )
                .await
                .and_then(|(value, _)| {
                    serde_json::from_value::<Preferences>(value).map_err(|_| api.invalid_read_err())
                });
            busy.set(false);
            if let Ok(value) = &result {
                #[cfg(feature = "demo")]
                api.notifications.show(DemoNotice::Saved);
                language.set(value.language.clone().unwrap_or_default());
                format.set(value.format_locale.clone().unwrap_or_default());
                zone.set(value.time_zone.clone().unwrap_or_default());
                show_offset.set(value.show_utc_offset);
                baseline.set(value.clone().into());
                state.apply(value.clone(), i18n);
                message.status(leptos_i18n::t_string!(i18n, preferences.saved).to_owned());
            } else if let Err(error) = result {
                validation.server(ticket, &error);
                message.error(error.message);
            }
        });
    };
    let preview = move || {
        let locale = optional(format.get());
        if locale
            .as_deref()
            .is_some_and(|v| !browser_datetime::supports_format_locale(v).unwrap_or(false))
        {
            return leptos_i18n::t_string!(i18n, preferences.invalid_format).to_owned();
        }
        let zone = optional(zone.get());
        if zone
            .as_deref()
            .is_some_and(|v| datetime::named_zone(v).is_err())
        {
            return leptos_i18n::t_string!(i18n, preferences.invalid_zone).to_owned();
        }
        browser_datetime::render_locale(sample(), locale.as_deref())
    };
    view! {
        <Card class="account-panel">
            <h2>{tr!(preferences.heading)}</h2>
            <p>{tr!(preferences.description)}</p>
            <QueryBoundary
                fetching=Signal::derive(move || read.fetching.get())
                has_data=Signal::derive(|| true)
                error=Signal::derive(move || state.error.get())
                noun=trs!(preferences.heading)
                refresh=read.refresh
            >
                <form class="account-form" novalidate on:submit=submit>
                    <ValidationSummary form=validation />
                    <div class="preference-field">
                        <Select
                            validation_field="language"
                            label=trs!(language.label)
                            value=language
                            disabled=busy
                            on_change=Callback::new(move |value| language.set(value))
                        >
                            <option value="">{tr!(preferences.browser_default)}</option>
                            {Locale::get_all()
                                .iter()
                                .map(|locale| {
                                    view! {
                                        <option value=locale.as_str() lang=locale.as_str()>
                                            {leptos_i18n::td_string!(*locale, language.native_name)}
                                        </option>
                                    }
                                })
                                .collect_view()}
                        </Select>
                        <div class="preference-reset">
                            <ActionButton
                                style=ButtonStyle::Ghost
                                size=ControlSize::Small
                                disabled=Signal::derive(move || {
                                    busy.get() || language.get().is_empty()
                                })
                                on_click=move |_| language.set(String::new())
                            >
                                {move || {
                                    leptos_i18n::t_string!(
                                        i18n, preferences.reset_default, value = leptos_i18n::td_string!(browser_language, language.native_name)
                                    )
                                }}
                            </ActionButton>
                        </div>
                    </div>
                    <div class="preference-field">
                        <SearchSelect
                            validation_field="format_locale"
                            id="date-format"
                            label=trs!(preferences.format_label)
                            search_label=trs!(preferences.search_formats)
                            value=format
                            options=format_options
                            disabled=busy
                        />
                        <div class="preference-reset">
                            <ActionButton
                                style=ButtonStyle::Ghost
                                size=ControlSize::Small
                                disabled=Signal::derive(move || {
                                    busy.get() || format.get().is_empty()
                                })
                                on_click=move |_| format.set(String::new())
                            >
                                {move || {
                                    leptos_i18n::t_string!(
                                        i18n, preferences.reset_default, value = browser_format_name.get()
                                    )
                                }}
                            </ActionButton>
                        </div>
                    </div>
                    <div class="preference-field">
                        <SearchSelect
                            validation_field="time_zone"
                            id="time-zone"
                            label=trs!(preferences.zone_label)
                            search_label=trs!(preferences.search_zones)
                            value=zone
                            options=zone_options
                            disabled=busy
                        />
                        <div class="preference-reset">
                            <ActionButton
                                style=ButtonStyle::Ghost
                                size=ControlSize::Small
                                disabled=Signal::derive(move || busy.get() || zone.get().is_empty())
                                on_click=move |_| zone.set(String::new())
                            >
                                {move || {
                                    leptos_i18n::t_string!(
                                        i18n, preferences.reset_default, value = browser_zone.get_value()
                                    )
                                }}
                            </ActionButton>
                        </div>
                    </div>
                    <Checkbox
                        label=trs!(preferences.show_offset)
                        checked=show_offset
                        disabled=busy
                        on_toggle=Callback::new(move |value| show_offset.set(value))
                    />
                    <p>
                        <strong>{tr!(preferences.preview)}</strong>
                        " "
                        {preview}
                    </p>
                    {message.view()}
                    <div class="account-actions">
                        <ActionButton kind="submit" style=ButtonStyle::Primary disabled=busy>
                            {move || {
                                if busy.get() {
                                    leptos_i18n::t_string!(i18n, ui.saving)
                                } else {
                                    leptos_i18n::t_string!(i18n, preferences.save)
                                }
                            }}
                        </ActionButton>
                    </div>
                </form>
            </QueryBoundary>
        </Card>
    }
}

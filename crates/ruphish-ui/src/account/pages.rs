//! Account pages using the public API and session-only browser actions.
use crate::account::menu as account_menu;
use crate::account::session::SessionAction;
use crate::account::users;
use crate::api::client::Api;
use crate::shared::components::*;
use crate::shared::feedback::Message;
use crate::tr;
use crate::trs;
use leptos::prelude::*;
use leptos::task::spawn_local_scoped_with_cancellation as spawn_local;
use ruphish_contracts::auth::BrowserSession;

pub(crate) use account_menu::copy_text;

#[derive(Clone, Copy)]
struct PasswordNotice(RwSignal<bool>);

/// localStorage key for the persisted desktop sidebar collapse state (per device).
const NAV_COLLAPSED_KEY: &str = "nav-collapsed";

/// Whether the viewport is in the mobile range where the sidebar is an off-canvas drawer.
/// Checked at click time so no resize listener is needed; the breakpoint matches the stylesheet.
fn viewport_is_narrow() -> bool {
    web_sys::window()
        .and_then(|window| window.match_media("(max-width: 700px)").ok().flatten())
        .is_some_and(|query| query.matches())
}

/// Sidebar-panel glyph for the collapse/expand control; the left column fills when the
/// sidebar is expanded and is hollow when collapsed, as a quiet state cue.
fn nav_toggle_icon(expanded: bool) -> impl IntoView {
    view! {
        <svg
            class="nav-toggle-icon"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.7"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
            focusable="false"
        >
            <rect x="3" y="4" width="18" height="16" rx="2" />
            <line x1="9" y1="4" x2="9" y2="20" />
            {expanded
                .then(|| {
                    view! {
                        <rect
                            x="3.9"
                            y="4.9"
                            width="4.2"
                            height="14.2"
                            rx="1"
                            fill="currentColor"
                            stroke="none"
                        />
                    }
                })}
        </svg>
    }
}

fn location() -> String {
    web_sys::window()
        .and_then(|w| w.location().pathname().ok())
        .unwrap_or_else(|| "/".into())
}
pub(super) fn navigate(path: &str) {
    if let Some(window) = web_sys::window() {
        let _ = window.location().set_href(path);
    }
}

fn requested_next() -> String {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .and_then(|s| {
            serde_urlencoded::from_str::<std::collections::HashMap<String, String>>(
                s.trim_start_matches('?'),
            )
            .ok()
        })
        .and_then(|mut query| query.remove("next"))
        .unwrap_or_else(|| "/".into())
}

fn decode_session(value: serde_json::Value) -> Result<BrowserSession, ()> {
    let session: BrowserSession = serde_json::from_value(value).map_err(|_| ())?;
    if session.user.is_some() && session.features.is_none() {
        return Err(());
    }
    Ok(session)
}

async fn read_session(api: Api) -> Result<BrowserSession, String> {
    let value = api.get("/auth/session").await.map_err(|e| e.message)?;
    decode_session(value)
        .map_err(|_| leptos_i18n::t_string!(api.i18n, ui.invalid_session_response).into())
}

/// A confirmed session transition may retry navigation, never the authentication write.
#[component]
fn SessionTransition(action: Memo<SessionAction>) -> impl IntoView {
    let i18n = crate::localization::use_i18n();
    let failed = RwSignal::new(false);
    let proceed = Callback::new(move |()| {
        let result = (|| {
            let window = web_sys::window().ok_or(())?;
            match action.get_untracked() {
                SessionAction::Redirect(destination) => window.location().replace(&destination),
                SessionAction::SignedOut => window.location().replace("/login"),
                SessionAction::SignIn => {
                    let next = location();
                    let query = serde_urlencoded::to_string([
                        ("next", next.as_str()),
                        ("reason", "session-ended"),
                    ])
                    .map_err(|_| ())?;
                    window.location().replace(&format!("/login?{query}"))
                }
                SessionAction::Reload => window.location().reload(),
                SessionAction::Continue | SessionAction::SigningIn => return Err(()),
            }
            .map_err(|_| ())
        })();
        failed.set(result.is_err());
    });
    Effect::new(move |_| {
        action.track();
        proceed.run(());
    });
    let title = Signal::derive(move || {
        if failed.get() {
            return leptos_i18n::t_string!(i18n, ui.session_navigation_failed).to_owned();
        }
        match action.get() {
            SessionAction::SignedOut => leptos_i18n::t_string!(i18n, ui.session_signed_out),
            SessionAction::SignIn => leptos_i18n::t_string!(i18n, ui.your_session_ended),
            SessionAction::Reload => leptos_i18n::t_string!(i18n, ui.refreshing_your_session),
            _ => leptos_i18n::t_string!(i18n, ui.opening_ruphish),
        }
        .to_owned()
    });
    let subtitle = Signal::derive(move || {
        if failed.get() {
            return leptos_i18n::t_string!(i18n, ui.session_navigation_failed_body).to_owned();
        }
        match action.get() {
            SessionAction::SignedOut => leptos_i18n::t_string!(i18n, ui.session_returning_to_login),
            SessionAction::SignIn => leptos_i18n::t_string!(i18n, ui.session_sign_in_to_continue),
            SessionAction::Reload => leptos_i18n::t_string!(i18n, ui.session_updating_access),
            _ => leptos_i18n::t_string!(i18n, ui.session_opening_workspace),
        }
        .to_owned()
    });
    let state = Signal::derive(move || {
        if failed.get() {
            SessionScreenState::Failed
        } else {
            SessionScreenState::Loading
        }
    });
    view! {
        <SessionScreen
            title=title
            subtitle=subtitle
            state=state
            recovery_label=trs!(ui.session_continue)
            recover=proceed
            recover_when_slow=true
        />
    }
}

pub(crate) fn app() -> impl IntoView {
    let i18n = crate::localization::use_i18n();
    crate::api::query::provide_client();

    let preferences = crate::shared::display_preferences::DisplayPreferences::provide();
    let session = RwSignal::new(None::<Result<BrowserSession, String>>);
    let api = Api::new(i18n);
    let owner = StoredValue::new(Owner::current());
    let load_session = move || {
        session.set(None);
        let generation = api.session_generation();
        // Retrying replaces the failure card; the request belongs to the app, not that card.
        owner.with_value(|owner| {
            if let Some(owner) = owner {
                owner.with(|| {
                    spawn_local(async move {
                        let loaded = read_session(api).await;
                        if !api.accepts_session_read(generation) {
                            return;
                        }
                        if let Ok(value) = &loaded {
                            if let Some(features) = value.features {
                                api.set_features(features);
                            }
                            preferences.apply(value.preferences.clone(), i18n);
                            api.observe_session(value, &requested_next());
                        }
                        session.set(Some(loaded));
                    });
                });
            }
        });
    };
    load_session();
    let retry_session = Callback::new(move |()| {
        if session.with_untracked(|value| matches!(value, Some(Err(_)))) {
            load_session();
        }
    });
    let navigation_guard = crate::shared::navigation::install_guard(move || api.active());
    let checking = RwSignal::new(false);
    let revalidate = move || {
        let generation = api.session_generation();
        if !api.accepts_session_read(generation)
            || !session.with_untracked(|value| matches!(value, Some(Ok(_))))
            || checking.get_untracked()
        {
            return;
        }
        checking.set(true);
        let preference_ticket = preferences.read_ticket();
        let feature_ticket = api.feature_ticket();
        // Global browser callbacks do not establish a Leptos owner themselves.
        owner.with_value(|owner| {
            if let Some(owner) = owner {
                owner.with(|| {
                    spawn_local(async move {
                        let loaded = read_session(api).await;
                        if !api.accepts_session_read(generation) {
                            checking.set(false);
                            return;
                        }
                        match loaded {
                            Ok(value) => {
                                api.observe_session(&value, &requested_next());
                                if api.active() {
                                    if feature_ticket == api.feature_ticket()
                                        && let Some(features) = value.features
                                    {
                                        api.set_features(features);
                                    }
                                    preferences.apply_read(
                                        preference_ticket,
                                        value.preferences,
                                        i18n,
                                    );
                                }
                            }
                            Err(error) => preferences.read_failed(preference_ticket, error),
                        }
                        checking.set(false);
                    })
                });
            }
        });
    };
    provide_context(crate::shared::display_preferences::PreferenceRefresh {
        fetching: checking,
        refresh: Callback::new(move |()| revalidate()),
    });
    let route = leptos_router::hooks::use_location();
    Effect::new(move |_| {
        route.pathname.track();
        route.search.track();
        revalidate();
    });
    let focus = window_event_listener(leptos::ev::focus, move |_| revalidate());
    let visible = window_event_listener(leptos::ev::visibilitychange, move |_| {
        if web_sys::window()
            .and_then(|w| w.document())
            .is_some_and(|d| !d.hidden())
        {
            revalidate();
        }
    });
    let pageshow = window_event_listener(leptos::ev::pageshow, move |_| revalidate());
    on_cleanup(move || {
        focus.remove();
        visible.remove();
        pageshow.remove();
    });
    // The authenticated shell survives routing and routine session checks.
    // Only an identity/permission change invalidates it.
    let action = Memo::new(move |_| api.session_action());
    // Starting/finishing a failed login must not remount and cancel the form's task.
    let active = Memo::new(move |_| action.get().active());
    view! {
        <div class="account-app">
            {#[cfg(feature = "demo")]
            {
                view! {
                    <DemoBanner />
                    <DemoToastHost notifications=api.notifications />
                }
            }} {navigation_guard}
            {move || {
                if !active.get() {
                    view! { <SessionTransition action=action /> }.into_any()
                } else {
                    match session.get() {
                        None => {
                            view! {
                                <SessionScreen
                                    title=trs!(ui.opening_ruphish)
                                    subtitle=trs!(ui.session_checking)
                                    recovery_label=trs!(ui.session_try_again)
                                    recover=retry_session
                                />
                            }
                                .into_any()
                        }
                        Some(Err(error)) => {
                            view! {
                                <SessionScreen
                                    title=trs!(ui.session_open_failed)
                                    subtitle=error
                                    state=SessionScreenState::Failed
                                    recovery_label=trs!(ui.session_try_again)
                                    recover=retry_session
                                />
                            }
                                .into_any()
                        }
                        Some(Ok(session)) if session.user.is_none() => {
                            login(api, session.csrf_token).into_any()
                        }
                        Some(Ok(session)) => shell(api, session).into_any(),
                    }
                }
            }}
        </div>
    }
}
fn login(api: Api, token: String) -> impl IntoView {
    let i18n = crate::localization::use_i18n();

    let token = StoredValue::new(token);
    let username = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let busy = Signal::derive(move || api.session_action() == SessionAction::SigningIn);
    let expired = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .is_some_and(|q| {
            q.trim_start_matches('?')
                .split('&')
                .any(|p| p == "reason=session-ended")
        });
    let message = Message::new(if expired {
        leptos_i18n::t_string!(i18n, ui.your_session_ended_sign_in_again_to_continue).to_owned()
    } else {
        String::new()
    });
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        if !api.begin_login() {
            return;
        }
        message.clear();
        spawn_local(async move {
            let next = requested_next();
            let result = api
                .form(
                    "/auth/login",
                    &token.get_value(),
                    &[
                        ("username", username.get_untracked()),
                        ("password", password.get_untracked()),
                        ("next", next),
                    ],
                )
                .await
                .and_then(|value| {
                    value["data"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| api.invalid_read())
                });
            password.set(String::new());
            match result {
                Ok(destination) => api.finish_login(Some(destination)),
                Err(error) => {
                    api.finish_login(None);
                    message.error(error);
                }
            }
        });
    };
    view! {
        <main class="login-screen">
            <section class="login-form">
                <div class="login-brand">{tr!(ui.ruphish)}</div>
                <h1>{tr!(ui.sign_in)}</h1>
                <p>{tr!(ui.manage_your_security_awareness_workspace)}</p>
                {#[cfg(feature = "demo")]
                {
                    view! {
                        <p class="demo-credentials">
                            <strong>{tr!(ui.username)}</strong>
                            ": demo"
                            <br />
                            <strong>{tr!(ui.password)}</strong>
                            ": demodemo"
                        </p>
                    }
                }}
                <form on:submit=submit>
                    <label>
                        {tr!(ui.username)}
                        <TextInput
                            name="username"
                            autocomplete="username"
                            required=true
                            value=Signal::derive(move || username.get())
                            on_input=move |e| username.set(event_target_value(&e))
                        />
                    </label>
                    <label>
                        {tr!(ui.password)}
                        <TextInput
                            name="password"
                            input_type="password"
                            autocomplete="current-password"
                            required=true
                            value=Signal::derive(move || password.get())
                            on_input=move |e| password.set(event_target_value(&e))
                        />
                    </label>
                    {message.view()}
                    <ActionButton
                        style=ButtonStyle::Primary
                        kind="submit"
                        disabled=Signal::derive(move || busy.get())
                    >
                        {move || {
                            if busy.get() {
                                leptos_i18n::t_string!(i18n, ui.signing_in)
                            } else {
                                leptos_i18n::t_string!(i18n, ui.sign_in)
                            }
                        }}
                    </ActionButton>
                </form>
            </section>
        </main>
    }
}
fn shell(api: Api, session: BrowserSession) -> impl IntoView {
    provide_context(api);
    let queries = expect_context::<leptos_fetch::QueryClient>();
    crate::overview::queries::OverviewQueries::provide(api, queries);
    crate::campaigns::queries::CampaignQueries::provide(api, queries);
    crate::resources::queries::ResourceQueries::provide(api, queries);
    crate::management_queries::ManagementQueries::provide(api, queries);
    provide_context(crate::resources::imports::drafts::ImportDrafts::default());
    provide_context(PasswordNotice(RwSignal::new(false)));
    provide_context(users::Notice(RwSignal::new(None)));
    let user = session.user.clone();
    provide_context(crate::resources::pages::ResourceAccess(
        user.as_ref().is_some_and(|user| {
            user.permissions
                .iter()
                .any(|permission| permission == "modify_objects")
        }),
    ));
    let username = user
        .as_ref()
        .map(|u| u.username.clone())
        .unwrap_or_default();
    let role_name = StoredValue::new(user.as_ref().map(|u| u.role.clone()));
    let role_name = Signal::derive(move || {
        role_name.with_value(|role| {
            role.as_ref()
                .map(|role| crate::localization::role_label(api.i18n, role))
                .unwrap_or_default()
        })
    });
    let admin = user
        .as_ref()
        .is_some_and(|u| u.permissions.iter().any(|p| p == "modify_system"));
    let required = user.as_ref().is_some_and(|u| u.password_change_required);
    let token = StoredValue::new(session.csrf_token.clone());
    provide_context(crate::campaigns::events::table::Csrf(token));
    let message = Message::new(String::new());
    let actor = session.actor.clone();
    let active = actor.is_some();
    let username_banner = username.clone();
    let can_leave = crate::shared::navigation::confirm_leave_action();
    let action_busy = RwSignal::new(false);
    let action_tasks = crate::shared::tasks::ViewTasks::default();
    let action = move |path: &'static str| {
        if action_busy.get_untracked() {
            return;
        }
        action_busy.set(true);
        action_tasks.spawn(async move {
            if !can_leave().await || !api.active() {
                action_busy.set(false);
                return;
            }
            match api.form(path, &token.get_value(), &[]).await {
                Ok(_) if path == "/auth/logout" => api.mark_signed_out(),
                Ok(value) => navigate(value["data"].as_str().unwrap_or("/login")),
                Err(error) => message.error(error),
            }
            action_busy.set(false);
        });
    };
    use crate::resources::pages as resources;
    use crate::resources::pages::Family;
    use crate::resources::pages::Screen;
    use leptos_router::{
        components::{Route, Routes},
        hooks::use_location,
        path,
    };
    let path = use_location().pathname;
    // Desktop icon-rail state persists per device; the mobile drawer is always ephemeral.
    let nav_collapsed = crate::shared::local_storage::persistent(NAV_COLLAPSED_KEY, false);
    let drawer_open = RwSignal::new(false);
    // Close the mobile drawer on any navigation so it never covers the page just opened.
    Effect::new(move |_| {
        path.track();
        drawer_open.set(false);
    });
    let expand_label = trs!(ui.expand_navigation);
    let collapse_label = trs!(ui.collapse_navigation);
    let session = StoredValue::new(session);
    enum AccountPage {
        Overview,
        Preferences,
        Password,
        Users(users::Screen),
        CompanySettings,
        StarterTemplates,
    }
    let account_page = move |page: AccountPage| {
        if required {
            return password_form(api, token.get_value(), true).into_any();
        }
        if active {
            return view! {
                <Card class="account-panel">
                    <h1>{tr!(ui.account_management)}</h1>
                    <p>{tr!(ui.exit_impersonation_to_manage_accounts_and_credentials)}</p>
                    <ActionButton
                        disabled=Signal::derive(move || action_busy.get())
                        on_click=move |_| action("/auth/impersonate/exit")
                    >
                        {tr!(ui.exit_impersonation)}
                    </ActionButton>
                </Card>
            }
            .into_any();
        }
        if matches!(
            page,
            AccountPage::Users(_) | AccountPage::CompanySettings | AccountPage::StarterTemplates
        ) && !admin
        {
            return view! {
                <StatusPage
                    title=trs!(ui.access_denied)
                    message=trs!(ui.administration_requires_permissions)
                    status=Some(403)
                >
                    <ActionLink href="/">{tr!(ui.go_to_dashboard)}</ActionLink>
                </StatusPage>
            }
            .into_any();
        }
        match page {
            AccountPage::Users(screen) => users::page(
                api,
                session.with_value(|s| s.user.as_ref().map(|u| u.id).unwrap_or_default()),
                token.get_value(),
                screen,
            )
            .into_any(),
            AccountPage::Password => password_form(api, token.get_value(), false).into_any(),
            AccountPage::Preferences => preferences_page(api, token.get_value()).into_any(),
            AccountPage::CompanySettings => {
                crate::settings::page::page(api, token.get_value()).into_any()
            }
            AccountPage::StarterTemplates => {
                crate::starter_templates::page::page(api, token.get_value()).into_any()
            }
            AccountPage::Overview => account_overview(api, session.get_value()).into_any(),
        }
    };
    let resource_page = move |family: Family, screen: Screen| {
        if required {
            password_form(api, token.get_value(), true).into_any()
        } else {
            match screen {
                Screen::List => resources::list(api, token.get_value(), family).into_any(),
                Screen::View => resources::detail(api, token.get_value(), family, false).into_any(),
                Screen::Edit => resources::detail(api, token.get_value(), family, true).into_any(),
            }
        }
    };
    let campaign_page = move |list: bool| {
        if required {
            password_form(api, token.get_value(), true).into_any()
        } else if list {
            crate::campaigns::pages::list(api, token.get_value()).into_any()
        } else {
            crate::campaigns::pages::entry().into_any()
        }
    };
    let draft_page = move |editing: bool| {
        if required {
            password_form(api, token.get_value(), true).into_any()
        } else {
            crate::campaigns::drafts::page(api, token.get_value(), editing).into_any()
        }
    };
    let integration_page = move |kind: crate::integrations::Kind, list: bool, editing: bool| {
        if required {
            password_form(api, token.get_value(), true).into_any()
        } else {
            view! {
                <Show
                    when=move || {
                        api.features
                            .with(|features| {
                                if kind.webhook() {
                                    features.webhooks_enabled
                                } else {
                                    features.reporting_mailboxes_enabled
                                }
                            })
                    }
                    fallback=move || crate::settings::page::disabled(admin && !active)
                >
                    {if list {
                        crate::integrations::list(api, token.get_value(), kind).into_any()
                    } else {
                        crate::integrations::page(api, token.get_value(), kind, editing).into_any()
                    }}
                </Show>
            }
            .into_any()
        }
    };
    let campaign_section = move |section| {
        if required {
            password_form(api, token.get_value(), true).into_any()
        } else {
            crate::campaigns::pages::detail(api, token.get_value(), section).into_any()
        }
    };
    let content = view! {
        <Routes fallback=|| {
            view! { <NotFoundPage back_href="/" back_label=trs!(ui.go_to_dashboard) /> }
        }>
            <Route
                path=path!("/login")
                view=move || {
                    view! {
                        <leptos_router::components::Redirect
                            path=ruphish_contracts::auth::login_destination(
                                &requested_next(),
                                required,
                            )
                            options=leptos_router::NavigateOptions {
                                replace: true,
                                ..Default::default()
                            }
                        />
                    }
                }
            />
            <Route
                path=path!("/logout")
                view=move || {
                    view! {
                        <Card class="account-panel">
                            <h1>{tr!(ui.sign_out)}</h1>
                            <p>
                                {tr!(
                                    ui.your_saved_work_will_remain_available_the_next_time_you_sign_in
                                )}
                            </p>
                            <ActionButton
                                style=ButtonStyle::Primary
                                disabled=Signal::derive(move || action_busy.get())
                                on_click=move |_| action("/auth/logout")
                            >
                                {tr!(ui.sign_out_2)}
                            </ActionButton>
                            <a class="cancel-link ghost" href="/">
                                {tr!(ui.stay_signed_in)}
                            </a>
                        </Card>
                    }
                }
            />
            <Route path=path!("/user") view=move || account_page(AccountPage::Overview) />
            <Route
                path=path!("/user/settings")
                view=move || account_page(AccountPage::Preferences)
            />
            <Route
                path=path!("/settings")
                view=move || account_page(AccountPage::CompanySettings)
            />
            <Route
                path=path!("/settings/starter-templates")
                view=move || account_page(AccountPage::StarterTemplates)
            />
            <Route path=path!("/user/password") view=move || account_page(AccountPage::Password) />
            <Route
                path=path!("/users")
                view=move || account_page(AccountPage::Users(users::Screen::List))
            />
            <Route
                path=path!("/users/new")
                view=move || account_page(AccountPage::Users(users::Screen::New))
            />
            <Route
                path=path!("/users/:id/edit")
                view=move || account_page(AccountPage::Users(users::Screen::Edit))
            />
            <Route
                path=path!("/")
                view=move || {
                    if required {
                        password_form(api, token.get_value(), true).into_any()
                    } else {
                        crate::overview::page::page().into_any()
                    }
                }
            />
            <Route
                path=path!("/webhooks")
                view=move || integration_page(crate::integrations::Kind::Webhook, true, false)
            />
            <Route
                path=path!("/webhooks/:id")
                view=move || integration_page(crate::integrations::Kind::Webhook, false, false)
            />
            <Route
                path=path!("/webhooks/:id/edit")
                view=move || integration_page(crate::integrations::Kind::Webhook, false, true)
            />
            <Route
                path=path!("/reporting-mailboxes")
                view=move || integration_page(crate::integrations::Kind::Mailbox, true, false)
            />
            <Route
                path=path!("/reporting-mailboxes/:id")
                view=move || integration_page(crate::integrations::Kind::Mailbox, false, false)
            />
            <Route
                path=path!("/reporting-mailboxes/:id/edit")
                view=move || integration_page(crate::integrations::Kind::Mailbox, false, true)
            />
            <Route path=path!("/campaigns/drafts/:id") view=move || draft_page(false) />
            <Route path=path!("/campaigns/drafts/:id/edit") view=move || draft_page(true) />
            <Route path=path!("/campaigns") view=move || campaign_page(true) />
            <Route
                path=path!("/campaigns/:id/setup")
                view=move || campaign_section(crate::campaigns::pages::Section::Setup)
            />
            <Route
                path=path!("/campaigns/:id/delivery")
                view=move || campaign_section(crate::campaigns::pages::Section::Delivery)
            />
            <Route
                path=path!("/campaigns/:id/results")
                view=move || campaign_section(crate::campaigns::pages::Section::Results)
            />
            <Route
                path=path!("/campaigns/:id/connections")
                view=move || campaign_section(crate::campaigns::pages::Section::Connections)
            />
            <Route
                path=path!("/campaigns/:id/results/recipients/:recipient")
                view=move || {
                    if required {
                        password_form(api, token.get_value(), true).into_any()
                    } else {
                        crate::campaigns::results::recipient::page(api).into_any()
                    }
                }
            />
            <Route
                path=path!("/campaigns/new")
                view=move || {
                    if required {
                        password_form(api, token.get_value(), true).into_any()
                    } else {
                        crate::campaigns::pages::new(api, token.get_value()).into_any()
                    }
                }
            />
            <Route path=path!("/campaigns/:id") view=move || campaign_page(false) />
            <Route
                path=path!("/domains")
                view=move || {
                    if required {
                        password_form(api, token.get_value(), true).into_any()
                    } else {
                        crate::domains::list(api, token.get_value()).into_any()
                    }
                }
            />
            <Route
                path=path!("/domains/:id")
                view=move || {
                    if required {
                        password_form(api, token.get_value(), true).into_any()
                    } else {
                        crate::domains::detail(api, token.get_value(), false).into_any()
                    }
                }
            />
            <Route
                path=path!("/domains/:id/edit")
                view=move || {
                    if required {
                        password_form(api, token.get_value(), true).into_any()
                    } else {
                        crate::domains::detail(api, token.get_value(), true).into_any()
                    }
                }
            />
            <Route path=path!("/groups") view=move || resource_page(Family::Groups, Screen::List) />
            <Route
                path=path!("/groups/:id")
                view=move || resource_page(Family::Groups, Screen::View)
            />
            <Route
                path=path!("/groups/:id/edit")
                view=move || resource_page(Family::Groups, Screen::Edit)
            />
            <Route
                path=path!("/templates")
                view=move || resource_page(Family::Templates, Screen::List)
            />
            <Route
                path=path!("/templates/:id")
                view=move || resource_page(Family::Templates, Screen::View)
            />
            <Route
                path=path!("/templates/:id/edit")
                view=move || resource_page(Family::Templates, Screen::Edit)
            />
            <Route
                path=path!("/learning-pages")
                view=move || resource_page(Family::LearningPages, Screen::List)
            />
            <Route
                path=path!("/learning-pages/:id")
                view=move || resource_page(Family::LearningPages, Screen::View)
            />
            <Route
                path=path!("/learning-pages/:id/edit")
                view=move || resource_page(Family::LearningPages, Screen::Edit)
            />
            <Route path=path!("/pages") view=move || resource_page(Family::Pages, Screen::List) />
            <Route
                path=path!("/pages/:id")
                view=move || resource_page(Family::Pages, Screen::View)
            />
            <Route
                path=path!("/pages/:id/edit")
                view=move || resource_page(Family::Pages, Screen::Edit)
            />
            <Route path=path!("/smtp") view=move || resource_page(Family::Profiles, Screen::List) />
            <Route
                path=path!("/smtp/:id")
                view=move || resource_page(Family::Profiles, Screen::View)
            />
            <Route
                path=path!("/smtp/:id/edit")
                view=move || resource_page(Family::Profiles, Screen::Edit)
            />
            <Route path=path!("/reset_password") view=move || account_page(AccountPage::Overview) />
        </Routes>
    };
    view! {
        <div
            class="admin-shell"
            data-nav-collapsed=move || nav_collapsed.get().then_some("")
            data-nav-open=move || drawer_open.get().then_some("")
        >
            <button
                type="button"
                class="nav-launcher"
                aria-controls="main-navigation"
                aria-expanded=move || if drawer_open.get() { "true" } else { "false" }
                aria-label=trs!(ui.open_navigation)
                on:click=move |_| drawer_open.set(true)
            >
                <svg
                    class="nav-launcher-icon"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="1.8"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    aria-hidden="true"
                    focusable="false"
                >
                    <path d="M4 7h16 M4 12h16 M4 17h16" />
                </svg>
            </button>
            <aside
                class="admin-nav"
                on:keydown=move |event: leptos::ev::KeyboardEvent| {
                    if event.key() == "Escape" {
                        drawer_open.set(false);
                    }
                }
            >
                <div class="nav-header">
                    <a class="product-name" href="/">
                        <img
                            src="/branding/ruphish-wordmark-white.svg"
                            alt=tr!(ui.ruphish)
                            width="1576"
                            height="512"
                        />
                    </a>
                    <button
                        type="button"
                        class="nav-toggle"
                        aria-controls="main-navigation"
                        aria-expanded=move || if nav_collapsed.get() { "false" } else { "true" }
                        aria-label=move || {
                            if nav_collapsed.get() {
                                expand_label.get()
                            } else {
                                collapse_label.get()
                            }
                        }
                        on:click=move |_| {
                            if viewport_is_narrow() {
                                drawer_open.set(false)
                            } else {
                                nav_collapsed.update(|collapsed| *collapsed = !*collapsed)
                            }
                        }
                    >
                        {move || nav_toggle_icon(!nav_collapsed.get())}
                    </button>
                </div>
                <nav id="main-navigation" aria-label=tr!(ui.main_navigation)>
                    {crate::shared::navigation::sections(path, admin)}
                </nav>
                {account_menu::menu(api, token.get_value(), username, role_name)}
            </aside>
            <div
                class="nav-scrim"
                aria-hidden="true"
                on:click=move |_| drawer_open.set(false)
            ></div>
            <div class="admin-content">
                {active
                    .then(|| {
                        view! {
                            <div class="impersonation" role="status">
                                <span>
                                    {tr!(ui.viewing_as)}<strong>{username_banner}</strong>
                                    {tr!(ui.administrator)}{actor.unwrap_or_default()}
                                </span>
                                <ActionButton
                                    disabled=Signal::derive(move || action_busy.get())
                                    on_click=move |_| action("/auth/impersonate/exit")
                                >
                                    {tr!(ui.exit_impersonation)}
                                </ActionButton>
                            </div>
                        }
                    })} {message.view()}{content}
            </div>
        </div>
    }
}
fn preferences_page(api: Api, token: String) -> impl IntoView {
    view! {
        <section class="account-overview">
            <div class="account-heading">
                <h1>{tr!(ui.settings)}</h1>
            </div>
            <crate::account::preferences::DisplayPreferencesForm api=api token=token />
        </section>
    }
}

fn password_form(api: Api, token: String, required: bool) -> impl IntoView {
    let i18n = crate::localization::use_i18n();

    let token = StoredValue::new(token);
    let current = RwSignal::new(String::new());
    let candidate = RwSignal::new(String::new());
    let confirm = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let message = Message::new(String::new());
    let validation = FormValidation::new(move || {
        let mut report =
            ruphish_domain::account::password::replacement(&candidate.get(), &confirm.get());
        if !required && current.get().is_empty() {
            report.reject(
                "current_password",
                ruphish_domain::validation::Code::Required,
                "Current password is required",
            );
        }
        report
    });
    let notice = use_context::<PasswordNotice>();
    let navigate_account = leptos_router::hooks::use_navigate();
    let cancel_navigation = navigate_account.clone();
    crate::shared::navigation::protect_draft(move || {
        !current.get().is_empty()
            || !candidate.get().is_empty()
            || !confirm.get().is_empty()
            || busy.get()
    });
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        if !validation.check() {
            return;
        }
        let ticket = validation.ticket();
        busy.set(true);
        message.clear();
        let navigate_account = navigate_account.clone();
        spawn_local(async move {
            let path = if required {
                "/auth/password/reset"
            } else {
                "/internal/password"
            };
            let fields = if required {
                vec![
                    ("password", candidate.get_untracked()),
                    ("confirm_password", confirm.get_untracked()),
                ]
            } else {
                vec![
                    ("current_password", current.get_untracked()),
                    ("new_password", candidate.get_untracked()),
                    ("confirm_new_password", confirm.get_untracked()),
                ]
            };
            let result = api.form_response(path, &token.get_value(), &fields).await;
            current.set(String::new());
            candidate.set(String::new());
            confirm.set(String::new());
            busy.set(false);
            match result {
                Ok(_) if required => navigate("/"),
                Ok(_) => {
                    #[cfg(feature = "demo")]
                    api.notifications.show(DemoNotice::Saved);
                    if let Some(notice) = notice {
                        notice.0.set(true);
                    }
                    navigate_account(
                        "/user",
                        leptos_router::NavigateOptions {
                            replace: true,
                            ..Default::default()
                        },
                    );
                }
                Err(error) => {
                    validation.server(ticket, &error);
                    message.error(error.message);
                }
            }
        });
    };
    view! {
        <Card class="account-panel password-page">
            {(!required)
                .then(|| {
                    view! { <BackLink href="/user">{tr!(ui.back_to_my_account)}</BackLink> }
                })}
            <h1>
                {move || {
                    if required {
                        leptos_i18n::t_string!(i18n, ui.choose_your_password)
                    } else {
                        leptos_i18n::t_string!(i18n, ui.change_password)
                    }
                }}
            </h1>
            <p>
                {move || {
                    if required {
                        leptos_i18n::t_string!(
                            i18n, ui.replace_your_temporary_password_to_finish_setting_up_your_account
                        )
                    } else {
                        leptos_i18n::t_string!(
                            i18n, ui.use_a_unique_password_changing_it_signs_out_your_other_sessions
                        )
                    }
                }}
            </p> <form class="account-form" novalidate on:submit=submit>
                <ValidationSummary form=validation />
                {(!required)
                    .then(|| {
                        view! {
                            <label>
                                {tr!(ui.current_password)}
                                <TextInput
                                    input_type="password"
                                    validation_field="current_password"
                                    disabled=busy
                                    autocomplete="current-password"
                                    required=true
                                    value=Signal::derive(move || current.get())
                                    on_input=move |e| current.set(event_target_value(&e))
                                />
                            </label>
                        }
                    })}
                <label>
                    {tr!(ui.new_password)}
                    <TextInput
                        input_type="password"
                        validation_field="password"
                        disabled=busy
                        autocomplete="new-password"
                        required=true
                        value=Signal::derive(move || candidate.get())
                        on_input=move |e| candidate.set(event_target_value(&e))
                    />
                </label>
                <label>
                    {tr!(ui.confirm_new_password)}
                    <TextInput
                        input_type="password"
                        validation_field="confirmation"
                        disabled=busy
                        autocomplete="new-password"
                        required=true
                        value=Signal::derive(move || confirm.get())
                        on_input=move |e| confirm.set(event_target_value(&e))
                    />
                </label>
                {message.view()}
                <ActionButton
                    style=ButtonStyle::Primary
                    kind="submit"
                    disabled=Signal::derive(move || busy.get())
                >
                    {move || {
                        if busy.get() {
                            leptos_i18n::t_string!(i18n, ui.saving)
                        } else {
                            leptos_i18n::t_string!(i18n, ui.save_password)
                        }
                    }}
                </ActionButton>
            </form>
            {(!required)
                .then(|| {
                    view! {
                        <div class="account-actions">
                            <ActionButton
                                style=ButtonStyle::Ghost
                                disabled=Signal::derive(move || busy.get())
                                on_click=move |_| {
                                    current.set(String::new());
                                    candidate.set(String::new());
                                    confirm.set(String::new());
                                    cancel_navigation("/user", Default::default());
                                }
                            >
                                {tr!(ui.cancel)}
                            </ActionButton>
                        </div>
                    }
                })}
        </Card>
    }
}
fn account_overview(api: Api, session: BrowserSession) -> impl IntoView {
    let i18n = crate::localization::use_i18n();

    let token = StoredValue::new(session.csrf_token.clone());
    let id = session.user.as_ref().map(|u| u.id).unwrap_or_default();
    let username = session
        .user
        .as_ref()
        .map(|u| u.username.clone())
        .unwrap_or_default();
    let role = StoredValue::new(session.user.as_ref().map(|u| u.role.clone()));
    let role = move || {
        role.with_value(|role| {
            role.as_ref()
                .map(|role| crate::localization::role_label(i18n, role))
                .unwrap_or_default()
        })
    };
    let base = StoredValue::new(
        web_sys::window()
            .and_then(|w| w.location().origin().ok())
            .map(|origin| format!("{origin}/api/"))
            .unwrap_or_default(),
    );
    let key = RwSignal::new(None::<String>);
    let message = Message::new(String::new());
    if let Some(notice) = use_context::<PasswordNotice>() {
        let mut success = false;
        notice.0.update(|value| success = std::mem::take(value));
        if success {
            message.status({
                leptos_i18n::t_string!(
                    i18n,
                    ui.password_changed_your_other_sessions_have_been_signed_out
                )
                .to_owned()
            });
        }
    }
    let confirm = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let reveal = move |_| {
        if busy.get_untracked() {
            return;
        }
        if key.get_untracked().is_some() {
            key.set(None);
            return;
        }
        busy.set(true);
        message.clear();
        spawn_local(async move {
            match load_api_key(api, id).await {
                Ok(value) => key.set(Some(value)),
                Err(error) => message.error(error),
            }
            busy.set(false);
        });
    };
    let copy = move |secret: bool| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        message.clear();
        let existing = key.get_untracked();
        spawn_local(async move {
            let value = if secret {
                match existing {
                    Some(value) => Ok(value),
                    None => load_api_key(api, id).await,
                }
            } else {
                Ok(base.get_value())
            };
            match value {
                Ok(value) => match account_menu::copy_text(&value).await {
                    Ok(()) => message.local_status(if secret { leptos_i18n::t_string!(i18n, ui.api_key_copied) } else { leptos_i18n::t_string!(i18n, ui.api_base_url_copied) }.into()),
                    Err(_) => message.error(if secret {
                        leptos_i18n::t_string!(i18n, ui.clipboard_access_is_unavailable_reveal_the_key_select_it_and_copy_it_manually)
                    } else { leptos_i18n::t_string!(i18n, ui.clipboard_access_is_unavailable_select_the_url_and_copy_it_manually) }.into()),
                },
                Err(error) => message.error(error),
            }
            busy.set(false);
        });
    };
    let rotate = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        message.clear();
        spawn_local(async move {
            match api.form("/api/reset", &token.get_value(), &[]).await {
                Ok(value) => {
                    key.set(value["data"].as_str().map(str::to_owned));
                    confirm.set(false);
                    #[cfg(feature = "demo")]
                    api.notifications.show(DemoNotice::Saved);
                    message.status({
                        leptos_i18n::t_string!(
                            i18n,
                            ui.api_key_replaced_update_integrations_that_used_the_previous_key
                        )
                        .to_owned()
                    });
                }
                Err(error) => message.error(error),
            }
            busy.set(false);
        });
    };
    view! {
        <section class="account-overview">
            <div class="account-heading">
                <h1>{tr!(ui.my_account)}</h1>
                <a class="button" href="/user/password">
                    {tr!(ui.change_password)}
                </a>
            </div>
            {message.view()}
            <div class="settings-stack">
                <Card class="account-panel">
                    <h2>{tr!(ui.account)}</h2>
                    <dl class="account-facts">
                        <div>
                            <dt>{tr!(ui.username)}</dt>
                            <dd>{username}</dd>
                        </div>
                        <div>
                            <dt>{tr!(ui.role)}</dt>
                            <dd>{role}</dd>
                        </div>
                    </dl>
                </Card>
                <Card class="account-panel">
                    <h2>{tr!(ui.api_access)}</h2>
                    <p>{tr!(ui.use_your_api_key_for_integrations_treat_it_like_a_password)}</p>
                    <div class="account-api-row">
                        <label>
                            {tr!(ui.api_base_url)}
                            <TextInput
                                readonly=true
                                value=base.get_value()
                                on_focus=Callback::new(move |e: leptos::ev::FocusEvent| {
                                    event_target::<web_sys::HtmlInputElement>(&e).select();
                                })
                            />
                        </label>
                        <ActionButton
                            disabled=Signal::derive(move || busy.get())
                            on_click=move |_| copy(false)
                        >
                            {tr!(ui.copy_url)}
                        </ActionButton>
                    </div>
                    <div class="account-api-row">
                        <label>
                            {tr!(ui.api_key)}
                            <TextInput
                                id="account-api-key"
                                class="secret-value"
                                readonly=true
                                value=Signal::derive(move || {
                                    key.get().unwrap_or_else(|| "\u{2022}".repeat(16))
                                })
                                on_focus=Callback::new(move |e: leptos::ev::FocusEvent| {
                                    if key.get_untracked().is_some() {
                                        event_target::<web_sys::HtmlInputElement>(&e).select();
                                    }
                                })
                            />
                        </label>
                        <div class="api-key-controls">
                            <button
                                type="button"
                                class="key-visibility"
                                disabled=move || busy.get()
                                on:click=reveal
                                aria-controls="account-api-key"
                                aria-label=tr!(ui.show_api_key)
                                aria-pressed=move || key.get().is_some().to_string()
                                title=move || {
                                    if key.get().is_some() {
                                        leptos_i18n::t_string!(i18n, ui.hide_api_key)
                                    } else {
                                        leptos_i18n::t_string!(i18n, ui.reveal_api_key)
                                    }
                                }
                            >
                                <svg
                                    viewBox="0 0 24 24"
                                    fill="none"
                                    stroke="currentColor"
                                    stroke-width="1.8"
                                    stroke-linecap="round"
                                    stroke-linejoin="round"
                                    aria-hidden="true"
                                    focusable="false"
                                >
                                    <path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z" />
                                    <circle cx="12" cy="12" r="3" />
                                    <path
                                        class:hidden-eye=move || key.get().is_some()
                                        d="m3 3 18 18"
                                    />
                                </svg>
                            </button>
                            <ActionButton
                                kind="button"
                                disabled=Signal::derive(move || busy.get())
                                on_click=move |_| copy(true)
                            >
                                {tr!(ui.copy_key)}
                            </ActionButton>
                        </div>
                    </div>
                    <div class="account-actions">
                        <ActionButton
                            disabled=Signal::derive(move || busy.get())
                            on_click=move |_| confirm.set(true)
                        >
                            {tr!(ui.replace_api_key)}
                        </ActionButton>
                    </div>
                    {move || {
                        confirm
                            .get()
                            .then(|| {
                                view! {
                                    <div class="confirmation">
                                        <p>
                                            {tr!(ui.the_previous_key_will_stop_working_immediately)}
                                        </p>
                                        <ActionButton
                                            style=ButtonStyle::Danger
                                            disabled=Signal::derive(move || busy.get())
                                            on_click=rotate
                                        >
                                            {tr!(ui.replace_key_now)}
                                        </ActionButton>
                                        <ActionButton
                                            style=ButtonStyle::Ghost
                                            disabled=Signal::derive(move || busy.get())
                                            on_click=move |_| confirm.set(false)
                                        >
                                            {tr!(ui.cancel)}
                                        </ActionButton>
                                    </div>
                                }
                            })
                    }}
                </Card>
            </div>
        </section>
    }
}

/// Only retrieve the secret on an explicit reveal/copy action.
async fn load_api_key(api: Api, id: i64) -> Result<String, String> {
    let i18n = api.i18n;

    let value = api
        .get(&format!("/api/users/{id}"))
        .await
        .map_err(|e| e.message)?;
    value["api_key"]
        .as_str()
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            leptos_i18n::t_string!(i18n, ui.the_server_did_not_return_an_api_key).to_owned()
        })
}

//! Household administration: members, their agent tokens and invites.
//! Authorization is enforced by the services, and by the handlers for
//! admin-only routes over actions members may also take on their own
//! behalf; a denial renders as a 403 page.

use std::str::FromStr as _;

use crate::http::routes::{Class, Routes, get, post};
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::identity::{Actor, DisplayName, Role};
use coffer_domain::ids::{AgentTokenId, InviteId, MemberId};
use coffer_domain::policy::{Action, TokenGrant, authorize};
use coffer_store::{AgentTokenRecord, Invite, InviteKind, Member};
use jiff::Timestamp;
use maud::{Markup, html};
use serde::Deserialize;
use url::Url;

use super::account::passkey_check::{Step, step};
use super::account::{token_item, viewer};
use super::areas::{areas_editor, areas_summary};
use super::grants::{Back, grants_editor, grants_summary};
use super::layout::{Frame, Nav, Viewer, csrf_field, empty_state, once, page};
use super::{PageError, PageForm, PageSession};
use crate::auth::{AuthError, Guarded};
use crate::http::AppState;
use crate::ledger::accounts::AccountView;
use crate::themes::Look;

pub fn routes() -> Routes {
    Routes::new()
        .route("/admin/members", get(Class::Read, members))
        .route("/admin/members/{id}/role", post(Class::Write, set_role))
        .route("/admin/members/{id}/disable", post(Class::Write, disable))
        .route("/admin/members/{id}/reenroll", post(Class::Write, reenroll))
        .route(
            "/admin/tokens/{id}/revoke",
            post(Class::Write, revoke_token),
        )
        .route(
            "/admin/invites",
            get(Class::Read, invites).post(Class::Write, create_invite),
        )
        .route(
            "/admin/invites/{id}/revoke",
            post(Class::Write, revoke_invite),
        )
}

async fn members(
    State(state): State<AppState>,
    session: PageSession,
) -> Result<Response, PageError> {
    let shown = MembersPage::read(&state, &session).await?;
    Ok(shown.draw(state.clock.now(), None).into_response())
}

/// Every agent token in the household, with its grants.
async fn every_token(
    state: &AppState,
    actor: &Actor,
) -> Result<Vec<(AgentTokenRecord, Vec<TokenGrant>)>, PageError> {
    let mut tokens = Vec::new();
    for token in state.agent_tokens.list_all(actor).await? {
        let grants = state
            .store
            .token_grants(token.id)
            .await
            .map_err(AuthError::from)?;
        tokens.push((token, grants));
    }
    Ok(tokens)
}

/// All that the members page is drawn from. Read apart from drawing it, which can't fail, so
/// that a re-enroll link is created only once the page that shows it can be drawn.
struct MembersPage {
    viewer: Viewer,
    look: Look,
    members: Vec<Member>,
    tokens: Vec<(AgentTokenRecord, Vec<TokenGrant>)>,
    accounts: Vec<AccountView>,
}

impl MembersPage {
    async fn read(state: &AppState, session: &PageSession) -> Result<Self, PageError> {
        let actor = session.actor();
        authorize(&actor, Action::ManageMembers).map_err(AuthError::from)?;
        let members = state.ledger.list_members(&actor).await;
        let accounts = state.ledger.list_accounts(&actor, true).await;
        Ok(Self {
            viewer: viewer(state, session).await,
            look: session.look(state).await,
            members: members.map_err(|err| PageError(err.into()))?,
            tokens: every_token(state, &actor).await?,
            accounts: accounts.map_err(|err| PageError(err.into()))?,
        })
    }

    fn draw(&self, now: Timestamp, link: Option<&Url>) -> Markup {
        let csrf = &self.viewer.csrf;
        let content = html! {
            h1 { "Members" }
            @if let Some(link) = link {
                (once("Re-enroll link created.", "new-link", link.as_str()))
            }
            p #result role="status" {}
            section.card {
                h2 { "People" }
                p.item-meta { "Making someone an admin or a re-enroll link asks for your passkey." }
                ul.items {
                    @for member in &self.members { (member_item(member, csrf)) }
                }
            }
            section.card {
                h2 { "Agent tokens" }
                (self.tokens_list(now))
            }
        };
        let frame = Frame {
            look: self.look,
            viewer: Some(&self.viewer),
            current: Some(Nav::More),
            narrow: false,
        };
        page(&frame, "Members", &content)
    }

    fn tokens_list(&self, now: Timestamp) -> Markup {
        let (csrf, accounts) = (&self.viewer.csrf, &self.accounts);
        let username = |id: MemberId| {
            self.members
                .iter()
                .find(|member| member.id == id)
                .map_or("unknown", |member| member.username.as_str())
        };
        html! {
            @if self.tokens.is_empty() {
                (empty_state(self.look, "No agent tokens in this household."))
            } @else {
                ul.items {
                    @for (token, grants) in &self.tokens {
                        (token_item(token, now, csrf, &format!("/admin/tokens/{}/revoke", token.id), &html! {
                            (username(token.member)) " · " code { (token.prefix) "…" }
                            " · Created " (token.created_at) " · Last used "
                            (token.last_used_at.map_or_else(|| "never".to_owned(), |at| at.to_string()))
                            " · " (grants_summary(grants, accounts))
                            " · " (areas_summary(token))
                        }, &html! {
                            (grants_editor(token, grants, accounts, now, csrf, Back::Members))
                            (areas_editor(token, now, csrf, Back::Members))
                        }))
                    }
                }
            }
        }
    }
}

fn member_item(member: &Member, csrf: &str) -> Markup {
    html! {
        li.item {
            div.item-main {
                span.item-title { (member.username.as_str()) }
                span.item-meta { (member.display_name) }
            }
            span.chip { (member.role.as_str()) }
            @if member.disabled_at.is_some() {
                span.chip.chip-quiet { "disabled" }
            } @else {
                span.chip { "active" }
                div.item-actions {
                    (role_form(member, csrf))
                    form method="post" action={ "/admin/members/" (member.id) "/reenroll" }
                        data-passkey-check {
                        (csrf_field(csrf))
                        button.btn type="submit" { "Re-enroll link" }
                    }
                    form method="post" action={ "/admin/members/" (member.id) "/disable" } {
                        (csrf_field(csrf))
                        button.btn type="submit" { "Disable" }
                    }
                }
            }
        }
    }
}

fn role_form(member: &Member, csrf: &str) -> Markup {
    html! {
        form method="post" action={ "/admin/members/" (member.id) "/role" } data-passkey-check {
            (csrf_field(csrf))
            select.input name="role" aria-label={ "Role for " (member.username.as_str()) } {
                @for role in [Role::Member, Role::Admin] {
                    option value=(role.as_str()) selected[role == member.role] { (role.as_str()) }
                }
            }
            button.btn type="submit" { "Set role" }
        }
    }
}

#[derive(Deserialize)]
struct RoleForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    passkey_check: String,
    role: String,
}

#[derive(Deserialize)]
struct CsrfOnly {
    #[serde(default)]
    csrf: String,
}

#[derive(Deserialize)]
struct CheckedForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    passkey_check: String,
}

fn parse_id<T: std::str::FromStr>(id: &str) -> Result<T, PageError> {
    id.parse().map_err(|_| PageError::not_found())
}

async fn set_role(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<RoleForm>,
) -> Result<Response, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let member: MemberId = parse_id(&id)?;
    let role = Role::from_str(&form.role).map_err(AuthError::Invalid)?;
    let what = Guarded::SetRole { member, role };
    let check = match step(&state, &actor, what, &form.passkey_check).await? {
        Step::Asked(answer) => return Ok(answer),
        Step::Act(check) => check,
    };
    state.identity.set_role(&actor, check, member, role).await?;
    Ok(Redirect::to("/admin/members").into_response())
}

async fn disable(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<CsrfOnly>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let member: MemberId = parse_id(&id)?;
    state.identity.disable_member(&actor, member).await?;
    Ok(Redirect::to("/admin/members"))
}

/// Revokes any member's agent token. Members revoke their own from the
/// account page; this route is for admins only.
async fn revoke_token(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<CsrfOnly>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    authorize(&actor, Action::ManageMembers).map_err(AuthError::from)?;
    let token: AgentTokenId = parse_id(&id)?;
    state.agent_tokens.revoke(&actor, token).await?;
    Ok(Redirect::to("/admin/members"))
}

async fn reenroll(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<CheckedForm>,
) -> Result<Response, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let member: MemberId = parse_id(&id)?;
    let what = Guarded::CreateReenroll(member);
    let check = match step(&state, &actor, what, &form.passkey_check).await? {
        Step::Asked(answer) => return Ok(answer),
        Step::Act(check) => check,
    };
    // Before the link exists: nothing after may fail, or nobody would see it.
    let shown = MembersPage::read(&state, &session).await?;
    let link = state
        .identity
        .create_reenroll(&actor, check, member)
        .await?;
    Ok(shown.draw(state.clock.now(), Some(&link)).into_response())
}

async fn invites(
    State(state): State<AppState>,
    session: PageSession,
) -> Result<Response, PageError> {
    let shown = InvitesPage::read(&state, &session).await?;
    Ok(shown.draw(None).into_response())
}

/// All that the invites page is drawn from. Read apart from drawing it, which can't fail, so
/// that an invite is created only once the page that shows its link can be drawn.
struct InvitesPage {
    viewer: Viewer,
    look: Look,
    pending: Vec<Invite>,
}

impl InvitesPage {
    async fn read(state: &AppState, session: &PageSession) -> Result<Self, PageError> {
        let pending = state
            .identity
            .list_pending_invites(&session.actor())
            .await?;
        Ok(Self {
            viewer: viewer(state, session).await,
            look: session.look(state).await,
            pending,
        })
    }

    fn draw(&self, link: Option<&Url>) -> Markup {
        let content = invites_content(self, link);
        let frame = Frame {
            look: self.look,
            viewer: Some(&self.viewer),
            current: Some(Nav::More),
            narrow: false,
        };
        page(&frame, "Invites", &content)
    }
}

fn invites_content(shown: &InvitesPage, link: Option<&Url>) -> Markup {
    let InvitesPage {
        viewer,
        look,
        pending,
    } = shown;
    let csrf = &viewer.csrf;
    html! {
        h1 { "Invites" }
        @if let Some(link) = link {
            (once("Invite link created.", "new-link", link.as_str()))
        }
        p #result role="status" {}
        section.card {
            h2 { "Invite someone" }
            form method="post" action="/admin/invites" data-passkey-check {
                (csrf_field(csrf))
                label.field {
                    "Role"
                    select #invite-role .input name="role" {
                        option value="member" { "member" }
                        option value="admin" { "admin" }
                    }
                }
                label.field {
                    "Display name (optional suggestion)"
                    input #invite-name .input type="text" name="display_name" maxlength="64";
                }
                button.btn.btn-primary type="submit" { "Create invite link" }
                p.fine { "Asks for your passkey." }
            }
        }
        section.card {
            h2 { "Pending invites" }
            @if pending.is_empty() {
                (empty_state(*look, "No pending invites."))
            } @else {
                ul.items {
                    @for invite in pending {
                        li.item {
                            div.item-main {
                                span.item-title {
                                    @match &invite.kind {
                                        InviteKind::Bootstrap => { "first admin" }
                                        InviteKind::NewMember { role, display_name } => {
                                            (role.as_str())
                                            @if let Some(name) = display_name { " (" (name) ")" }
                                        }
                                        InviteKind::Reenroll { member } => { "re-enroll " (member) }
                                    }
                                }
                                span.item-meta {
                                    "Created " (invite.created_at) " · Expires " (invite.expires_at)
                                }
                            }
                            div.item-actions {
                                form method="post" action={ "/admin/invites/" (invite.id) "/revoke" } {
                                    (csrf_field(csrf))
                                    button.btn type="submit" { "Revoke" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct InviteForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    passkey_check: String,
    role: String,
    #[serde(default)]
    display_name: String,
}

async fn create_invite(
    State(state): State<AppState>,
    session: PageSession,
    PageForm(form): PageForm<InviteForm>,
) -> Result<Response, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let role = Role::from_str(&form.role).map_err(AuthError::Invalid)?;
    let name = form.display_name.trim();
    let display_name = (!name.is_empty())
        .then(|| DisplayName::parse(name))
        .transpose()
        .map_err(AuthError::Invalid)?;
    let what = Guarded::CreateInvite {
        role,
        display_name: display_name.clone(),
    };
    let check = match step(&state, &actor, what, &form.passkey_check).await? {
        Step::Asked(answer) => return Ok(answer),
        Step::Act(check) => check,
    };
    // Before the invite exists: nothing after may fail, or nobody would see its link.
    let mut shown = InvitesPage::read(&state, &session).await?;
    let link = state
        .identity
        .create_invite(&actor, check, role, display_name)
        .await?;
    // The list with the new invite in it. Without it the link is still shown.
    match state.identity.list_pending_invites(&actor).await {
        Ok(pending) => shown.pending = pending,
        Err(err) => tracing::warn!(error = %err, "could not list the invites beside a new one"),
    }
    Ok(shown.draw(Some(&link)).into_response())
}

async fn revoke_invite(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<CsrfOnly>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let invite: InviteId = parse_id(&id)?;
    state.identity.revoke_invite(&actor, invite).await?;
    Ok(Redirect::to("/admin/invites"))
}

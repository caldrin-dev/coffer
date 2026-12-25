//! The phone apps signed in as the member, on the account page. Ending one only takes access
//! away, so it asks for no passkey.

use std::str::FromStr as _;

use crate::http::routes::{Class, Routes, post};
use axum::extract::{Path, State};
use axum::response::Redirect;
use coffer_domain::ids::AppSessionId;
use coffer_store::AppSessionRecord;
use maud::{Markup, html};

use super::CsrfOnly;
use crate::http::AppState;
use crate::http::pages::layout::csrf_field;
use crate::http::pages::{PageError, PageForm, PageSession};

pub(super) fn routes() -> Routes {
    Routes::new()
        .route("/account/apps/{id}/end", post(Class::Write, end))
        .route("/account/apps/end", post(Class::Write, end_all))
}

pub(super) fn card(apps: &[AppSessionRecord], csrf: &str) -> Markup {
    html! {
        section.card {
            h2 { "Phone apps" }
            @if apps.is_empty() {
                p.item-meta { "No phone app is signed in as you. Signing in starts in the app." }
            } @else {
                p.item-meta { "Each sees and changes what you can. The names are the apps' own." }
                ul.items {
                    @for app in apps {
                        li.item {
                            div.item-main {
                                span.item-title { bdi { (app.label.as_str()) } }
                                span.item-meta {
                                    "Signed in " (app.started_at) " · Last used " (app.last_used_at)
                                }
                            }
                            div.item-actions {
                                form method="post" action={ "/account/apps/" (app.id) "/end" } {
                                    (csrf_field(csrf))
                                    button.btn type="submit" { "Sign out" }
                                }
                            }
                        }
                    }
                }
                form method="post" action="/account/apps/end" {
                    (csrf_field(csrf))
                    button.btn type="submit" { "Sign out every app" }
                }
            }
        }
    }
}

async fn end(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<CsrfOnly>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let id = AppSessionId::from_str(&id).map_err(|_| PageError::not_found())?;
    state.identity.apps().end_own(&actor, id).await?;
    Ok(Redirect::to("/account"))
}

async fn end_all(
    State(state): State<AppState>,
    session: PageSession,
    PageForm(form): PageForm<CsrfOnly>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    state.identity.apps().end_all_own(&actor).await?;
    Ok(Redirect::to("/account"))
}

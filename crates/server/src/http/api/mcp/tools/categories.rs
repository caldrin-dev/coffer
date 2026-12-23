//! The tools that create and change categories and their groups.

use axum::extract::State;
use axum::http::Method;
use coffer_domain::policy::WriteArea;
use utoipa::openapi::path::ParameterIn::Path;

use super::create::{created, creation};
use super::{Needs, Row, as_operation, reply};
use crate::http::api::categories;
use crate::http::api::extract::{TypedJson, TypedPath};

pub(super) const ROWS: &[Row] = &[
    Row {
        name: "create_category",
        title: "Create a category",
        operation: "createCategory",
        needs: Needs::Area(WriteArea::Categories),
        lead: "Categories are shared by every account and member, so create one only when the \
               member asked for it, after `list_categories` shows none that fits. Archiving one \
               later keeps existing splits. It needs `write` and the `categories` area.",
        input: |operation| operation.input_with_key(),
        call: |call| {
            Box::pin(async move {
                let create = creation(call.arguments, "/api/v1/categories")?;
                created(
                    categories::create(
                        State(call.state),
                        call.actor,
                        Method::POST,
                        create.uri,
                        create.key,
                        create.body,
                    )
                    .await,
                )
                .await
            })
        },
    },
    Row {
        name: "update_category",
        title: "Change, move or archive a category",
        operation: "updateCategory",
        needs: Needs::Area(WriteArea::Categories),
        lead: "Categories are shared by every account and member, so a change shows everywhere: \
               do it only when the member asked for it. Archiving keeps existing splits and can \
               be undone with `archived: false`. It needs `write` and the `categories` area.",
        input: as_operation,
        call: |mut call| {
            Box::pin(async move {
                let path = call.arguments.take(&Path)?;
                let changes = call.arguments.body()?;
                reply(
                    categories::update(
                        State(call.state),
                        call.actor,
                        TypedPath(path),
                        TypedJson(changes),
                    )
                    .await,
                )
            })
        },
    },
    Row {
        name: "create_category_group",
        title: "Create a category group",
        operation: "createCategoryGroup",
        needs: Needs::Area(WriteArea::Categories),
        lead: "Groups hold categories and are shared by every account and member, so create one \
               only when the member asked for it, after `list_categories` shows none that fits. \
               Archiving one later keeps existing splits. It needs `write` and the `categories` \
               area.",
        input: |operation| operation.input_with_key(),
        call: |call| {
            Box::pin(async move {
                let create = creation(call.arguments, "/api/v1/category-groups")?;
                created(
                    categories::create_group(
                        State(call.state),
                        call.actor,
                        Method::POST,
                        create.uri,
                        create.key,
                        create.body,
                    )
                    .await,
                )
                .await
            })
        },
    },
    Row {
        name: "update_category_group",
        title: "Change or archive a category group",
        operation: "updateCategoryGroup",
        needs: Needs::Area(WriteArea::Categories),
        lead: "Groups are shared by every account and member, so a change shows everywhere: do \
               it only when the member asked for it. Archiving keeps existing splits and can be \
               undone with `archived: false`. It needs `write` and the `categories` area.",
        input: as_operation,
        call: |mut call| {
            Box::pin(async move {
                let path = call.arguments.take(&Path)?;
                let changes = call.arguments.body()?;
                reply(
                    categories::update_group(
                        State(call.state),
                        call.actor,
                        TypedPath(path),
                        TypedJson(changes),
                    )
                    .await,
                )
            })
        },
    },
];

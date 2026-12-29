//! The class of every route: what kind of request it takes, which decides what it may hold
//! while it runs (`docs/superpowers/specs/2026-12-24-coffer-request-limits-design.md` §7).
//!
//! A class is an argument of what adds a route, one for each method: [`get`] and [`post`] here,
//! `ApiRouter::op` for the API. A clippy lint refuses axum's own route functions everywhere
//! else in this crate (`clippy.toml`), so no route goes without one.

use std::collections::{HashMap, HashSet};

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::handler::Handler;
use axum::http::Method;
use axum::routing::MethodRouter;

use super::AppState;
use crate::places::Needs;

/// What kind of request a route takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Read,
    /// Works out a report.
    Report,
    /// Holds the write turn.
    Write,
    /// Works out a report while it holds the write turn.
    ReportingWrite,
    /// Commits in steps, so it leaves the write turn to others between them.
    Long,
    /// Asks a provider.
    Provider(Place),
    /// `/mcp`: each call of a tool has the class of the tool's operation.
    PerTool,
    /// The question that may wait for a change: a [`Self::Read`] whenever it reads, and without
    /// any place, its entry included, while it waits. Its handler takes them and gives them back.
    HeldRead,
    /// Takes nothing: signing in and out, and what needs no credential.
    Open,
}

/// Whether a request that asks a provider takes one of its places, as changing a connection
/// does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Taken,
    None,
}

impl Class {
    /// The class in a log or a test.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Report => "report",
            Self::Write => "write",
            Self::ReportingWrite => "reporting_write",
            Self::Long => "long",
            Self::Provider(Place::Taken) => "provider",
            Self::Provider(Place::None) => "provider_without_place",
            Self::PerTool => "per_tool",
            Self::HeldRead => "held_read",
            Self::Open => "open",
        }
    }

    /// What a request of this class takes besides its entry, which [`Self::Open`] doesn't take
    /// either. One that asks a provider takes that provider's place in its handler, and may wait
    /// minutes for a bank, so it has no running place.
    pub(crate) fn needs(self) -> Needs {
        let (turn, report, running) = match self {
            Self::Read | Self::HeldRead | Self::Long => (false, false, true),
            Self::Report => (false, true, true),
            Self::Write => (true, false, true),
            Self::ReportingWrite => (true, true, true),
            Self::Provider(_) | Self::PerTool | Self::Open => (false, false, false),
        };
        Needs {
            turn,
            report,
            running,
        }
    }
}

/// The largest body of a route that sets no limit of its own: axum's.
const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;

/// The method whose handler answers `method`: a `HEAD` is its `GET`'s.
fn as_routed(method: &Method) -> &Method {
    if method == Method::HEAD {
        &Method::GET
    } else {
        method
    }
}

/// The classes of the routes of a router.
#[derive(Debug, Clone, Default)]
pub(crate) struct Classes {
    paths: HashMap<String, Vec<(Method, Class)>>,
    body_limits: HashMap<String, usize>,
    /// The routes whose requests need a place to work on a statement.
    on_statements: HashSet<(String, Method)>,
    /// Those of the API's operations again, by `operationId`, which is how a tool finds its own.
    operations: HashMap<String, Class>,
}

impl Classes {
    fn add(&mut self, path: &str, method: Method, class: Class) {
        self.paths
            .entry(path.to_owned())
            .or_default()
            .push((method, class));
    }

    /// Adds the API operation `operation`, routed at `path`.
    pub(crate) fn add_operation(
        &mut self,
        path: &str,
        method: Method,
        operation: &str,
        class: Class,
    ) {
        self.add(path, method, class);
        self.operations.insert(operation.to_owned(), class);
    }

    /// Has the route `path` take a body of up to `limit` bytes, whatever its router's limit.
    pub(crate) fn limit_body(&mut self, path: &str, limit: usize) {
        self.body_limits.insert(path.to_owned(), limit);
    }

    /// Has a request for `method` on the route `path` take a place to work on a statement.
    pub(crate) fn work_on_statements(&mut self, path: &str, method: Method) {
        self.on_statements.insert((path.to_owned(), method));
    }

    /// Whether a request for `method` on the route `path` needs a place to work on a statement.
    pub(crate) fn is_on_statements(&self, method: &Method, path: Option<&str>) -> bool {
        path.is_some_and(|path| {
            let routed = (path.to_owned(), as_routed(method).clone());
            self.on_statements.contains(&routed)
        })
    }

    /// The class of a request for `method` on the route `path`, if it matched one. `HEAD` has
    /// its `GET`'s, and what no route takes is [`Class::Open`].
    pub(crate) fn of(&self, method: &Method, path: Option<&str>) -> Class {
        let method = as_routed(method);
        path.and_then(|path| self.paths.get(path))
            .and_then(|routed| routed.iter().find(|(routed, _)| routed == method))
            .map_or(Class::Open, |(_, class)| *class)
    }

    /// The class of the API operation `operation`, if there is one.
    pub(crate) fn of_operation(&self, operation: &str) -> Option<Class> {
        self.operations.get(operation).copied()
    }

    /// The largest body the route `path` takes.
    pub(crate) fn body_limit(&self, path: Option<&str>) -> usize {
        path.and_then(|path| self.body_limits.get(path))
            .map_or(DEFAULT_BODY_LIMIT, |limit| *limit)
    }

    /// Every route with its class.
    #[cfg(feature = "testkit")]
    pub(crate) fn all(&self) -> impl Iterator<Item = (&str, &Method, Class)> {
        self.paths.iter().flat_map(|(path, routed)| {
            routed
                .iter()
                .map(move |(method, class)| (path.as_str(), method, *class))
        })
    }

    fn extend(&mut self, other: Self) {
        for (path, routed) in other.paths {
            self.paths.entry(path).or_default().extend(routed);
        }
        self.body_limits.extend(other.body_limits);
        self.on_statements.extend(other.on_statements);
        self.operations.extend(other.operations);
    }
}

/// The handlers of one path, each with its class.
pub(crate) struct Methods {
    router: MethodRouter<AppState>,
    classes: Vec<(Method, Class)>,
}

/// `GET` on a path, and so `HEAD`.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place a GET is routed, with its class"
)]
pub(crate) fn get<H, T>(class: Class, handler: H) -> Methods
where
    H: Handler<T, AppState>,
    T: 'static,
{
    Methods {
        router: axum::routing::get(handler),
        classes: vec![(Method::GET, class)],
    }
}

/// `POST` on a path.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place a POST is routed, with its class"
)]
pub(crate) fn post<H, T>(class: Class, handler: H) -> Methods
where
    H: Handler<T, AppState>,
    T: 'static,
{
    Methods {
        router: axum::routing::post(handler),
        classes: vec![(Method::POST, class)],
    }
}

impl Methods {
    /// `POST` on the same path.
    pub(crate) fn post<H, T>(mut self, class: Class, handler: H) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        let post = post(class, handler);
        self.router = self.router.merge(post.router);
        self.classes.extend(post.classes);
        self
    }
}

/// Routes and their classes, built together.
#[derive(Default)]
pub(crate) struct Routes {
    router: Router<AppState>,
    classes: Classes,
}

impl Routes {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Routes already classed, as the API's are.
    pub(crate) fn classed(router: Router<AppState>, classes: Classes) -> Self {
        Self { router, classes }
    }

    /// Adds the handlers of `path`.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place a path is routed, and only with classed handlers"
    )]
    pub(crate) fn route(mut self, path: &str, methods: Methods) -> Self {
        self.router = self.router.route(path, methods.router);
        for (method, class) in methods.classes {
            self.classes.add(path, method, class);
        }
        self
    }

    pub(crate) fn merge(mut self, other: Self) -> Self {
        self.router = self.router.merge(other.router);
        self.classes.extend(other.classes);
        self
    }

    /// Limits the body of the routes added so far, but of those that have a limit of their own.
    pub(crate) fn body_limit(mut self, limit: usize) -> Self {
        self.router = self.router.layer(DefaultBodyLimit::max(limit));
        for path in self.classes.paths.keys() {
            let limits = &mut self.classes.body_limits;
            limits.entry(path.clone()).or_insert(limit);
        }
        self
    }

    /// What answers a path no route takes. It has no class of its own: it is [`Class::Open`].
    #[expect(
        clippy::disallowed_methods,
        reason = "a path without a route is Open, which `Classes::of` answers"
    )]
    pub(crate) fn fallback<H, T>(mut self, handler: H) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.router = self.router.fallback(handler);
        self
    }

    pub(crate) fn classes(&self) -> &Classes {
        &self.classes
    }

    pub(crate) fn into_parts(self) -> (Router<AppState>, Classes) {
        (self.router, self.classes)
    }
}

#[cfg(test)]
mod tests {
    use axum::http::Method;

    use super::{Class, Routes, get};

    #[test]
    fn head_is_its_get_and_what_no_route_takes_is_open() {
        let routes = Routes::new()
            .route("/report", get(Class::Report, || async {}))
            .route("/change", super::post(Class::Write, || async {}));
        let classes = routes.classes();
        for (method, path, class) in [
            (Method::HEAD, Some("/report"), Class::Report),
            (Method::HEAD, Some("/change"), Class::Open),
            (Method::POST, Some("/report"), Class::Open),
            (Method::DELETE, Some("/change"), Class::Open),
            (Method::GET, Some("/missing"), Class::Open),
            (Method::GET, None, Class::Open),
        ] {
            assert_eq!(classes.of(&method, path), class, "{method} {path:?}");
        }
    }
}

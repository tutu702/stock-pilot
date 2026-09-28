//! CORS layer.
//!
//! Reads the `cors_allowed_origins` from `AppConfig` and exposes a
//! `tower_http::cors::CorsLayer` configured for the SPA on `localhost:5173`
//! (and the production equivalent). All standard methods + JSON content.
//!
//! Note: when `allow_credentials(true)` is on, the spec disallows the `*`
//! wildcard for `Allow-Headers`. We enumerate the headers we actually need.

use axum::http::{header, HeaderName, HeaderValue};
use tower_http::cors::{AllowHeaders, AllowMethods, CorsLayer};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::config::AppConfig;

pub fn layer(state: &AppConfig) -> CorsLayer {
    let origins: Vec<_> = state
        .cors_allowed_origins
        .iter()
        .filter_map(|s| s.parse().ok())
        .collect();

    // Enumerate headers + methods explicitly — wildcards are invalid alongside
    // `allow_credentials(true)` per the CORS spec.
    let allowed_headers: AllowHeaders = [
        header::CONTENT_TYPE,
        header::AUTHORIZATION,
        header::ACCEPT,
        HeaderName::from_static("x-request-id"),
    ]
    .into_iter()
    .collect::<Vec<_>>()
    .into();

    let allowed_methods: AllowMethods = [
        axum::http::Method::GET,
        axum::http::Method::POST,
        axum::http::Method::PUT,
        axum::http::Method::PATCH,
        axum::http::Method::DELETE,
        axum::http::Method::OPTIONS,
    ]
    .into_iter()
    .collect::<Vec<_>>()
    .into();

    let mut layer = CorsLayer::new()
        .allow_methods(allowed_methods)
        .allow_headers(allowed_headers)
        .allow_credentials(true);

    if !origins.is_empty() {
        layer = layer.allow_origin(origins);
    } else {
        // Permissive wildcard (dev-only fallback).
        layer = layer.allow_origin(tower_http::cors::Any);
    }
    layer
}

/// Eavesdrop-free `X-Content-Type-Options: nosniff` header for every response.
pub fn security_headers() -> SetResponseHeaderLayer<HeaderValue> {
    let value = HeaderValue::from_static("nosniff");
    SetResponseHeaderLayer::if_not_present(
        HeaderName::from_static("x-content-type-options"),
        value,
    )
}

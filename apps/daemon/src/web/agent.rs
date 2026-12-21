//! Headless connector routes. Authentication also covers MCP discovery and ping.
use super::*;
use nyoru_agent::{
    mcp,
    operations::{Operation, connector_operations},
};

pub(super) fn router(relay: Arc<Relay>, origin: &str) -> Router<Arc<Relay>> {
    let mut api = json!({
        "openapi": "3.1.0",
        "info": {"title": "Nyoru SSH", "version": env!("CARGO_PKG_VERSION")},
        "servers": [{"url": origin}],
        "security": [{"instance": []}],
        "components": {"securitySchemes": {"instance": {"type": "http", "scheme": "bearer"}}},
        "paths": {}
    });
    let mut routes = Router::new()
        .route("/mcp", post(message))
        .route("/v1/rpc", post(rpc))
        .route("/v1/tasks/{id}", get(task))
        .route("/v1/tasks/{id}/claim", post(claim));
    // Build the self-contained document and the actual routes from the same list.
    for op in connector_operations() {
        let path = format!("/v1/{}", op.name);
        let mut description = json!({
            "operationId": op.name, "description": op.description,
            "responses": {
                "200": {
                    "description": "Check ok before using data. On RESULT_UNKNOWN, query operation with the original ID. Never retry an uncertain write.",
                    "content": {"application/json": {"schema": {
                        "type": "object", "required": ["ok"],
                        "properties": {"ok": {"type": "boolean"}, "data": {}, "code": {"type": "string"}, "message": {"type": "string"}}
                    }}}
                },
                "default": {"description": "Invalid request or access denied"}
            }
        });
        let handler = if op.parameters().next().is_none() {
            api["paths"][&path]["get"] = description;
            get(read_tool)
        } else {
            description["requestBody"] = json!({
                "required": true, "content": {"application/json": {"schema": op.input_schema()}}
            });
            api["paths"][&path]["post"] = description;
            post(call_tool)
        };
        routes = routes.route(&path, handler.layer(Extension(op)));
    }
    let document = axum::body::Bytes::from(api.to_string());
    routes
        .route_layer(middleware::from_fn_with_state(relay, authenticate))
        .route(
            "/openapi.json",
            get(move || async move { ([(header::CONTENT_TYPE, "application/json")], document) }),
        )
}

async fn authenticate(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    req: Request,
    next: Next,
) -> Response {
    // Never supply a viewer here. A web_login token must not become a connector.
    let identity = relay.browser(&token.0, json!({"op":"whoami"})).await;
    let actor = &identity["data"];
    if identity["ok"] != true
        || actor["owner"] != false
        || actor["local"] != false
        || !matches!(
            actor["role"].as_str(),
            Some("observe" | "approve" | "operate")
        )
        || !actor["instance_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && !id.starts_with("ext-"))
    {
        return fail(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "An active Agent instance is required",
        );
    }
    if req.uri().query().is_some() {
        return fail(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Unexpected query",
        );
    }
    if req.uri().path() == "/v1/whoami" && req.method() == axum::http::Method::GET {
        return response(identity);
    }
    next.run(req).await
}

async fn read_tool(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    Extension(op): Extension<&'static Operation>,
) -> Response {
    response(relay.browser(&token.0, json!({"op":op.name})).await)
}

async fn call_tool(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    Extension(op): Extension<&'static Operation>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let args = match body {
        Ok(Json(args)) => args,
        Err(e) => return invalid_body(e),
    };
    invoke(&relay, &token, op, &args).await
}

async fn invoke(relay: &Relay, token: &Bearer, op: &Operation, args: &Value) -> Response {
    match mcp::tool_request(op, Some(args)) {
        Ok(request) => response(relay.browser(&token.0, request).await),
        Err(reason) => fail(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &reason),
    }
}

async fn rpc(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let mut args = match body {
        Ok(Json(args)) => args,
        Err(e) => return invalid_body(e),
    };
    let Some(Value::String(name)) = args.as_object_mut().and_then(|o| o.remove("op")) else {
        return fail(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Expected an operation",
        );
    };
    let Some(op) = connector_operations().find(|op| op.name == name) else {
        return fail(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Unavailable connector tool",
        );
    };
    invoke(&relay, &token, op, &args).await
}

async fn message(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let version = HeaderName::from_static("mcp-protocol-version");
    if headers.contains_key(&version)
        && !one(&headers, version).is_some_and(|v| mcp::VERSIONS.contains(&v))
    {
        return fail(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Unsupported MCP version",
        );
    }
    let msg = match body {
        Ok(Json(msg)) => msg,
        Err(e) => return invalid_body(e),
    };
    match mcp::stateless(&msg, move |request| {
        let relay = relay.clone();
        let token = token.clone();
        async move { Ok(relay.browser(&token.0, request).await) }
    })
    .await
    {
        Some(reply) => Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

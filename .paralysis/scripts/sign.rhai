// Sign the request: an HMAC of method, path and timestamp, in two headers.
let stamp = timestamp().to_string();
let payload = request.method + "\n" + request.url + "\n" + stamp;
request.headers["X-Timestamp"] = stamp;
request.headers["X-Signature"] = hmac_sha256(vars.get("password"), payload);

---
title: Authentication
description: Protect your Zhang Accounting instance with a login page, a password and passkeys.
sidebar:
  order: 5
---

Without any configuration, everyone who can reach Zhang Accounting can read and change the ledger. Enable at least one sign-in method when the instance is reachable by others, for example when it is deployed on a server.

Two methods are available, and they can be combined:

| `ZHANG_AUTH` | `ZHANG_PASSKEY` | The login page shows |
| --- | --- | --- |
| not set | not set | no login page, the web UI opens directly |
| set | not set | a username and password form |
| not set | set | a **Sign in with passkey** button |
| set | set | both |

Once a method is enabled, opening the web UI shows a login page. After signing in, the browser keeps a session cookie, so you stay signed in until the session expires or you choose **Sign out**.

## Password

The password method uses a username and a password, given in the format `{USERNAME}:{PASSWORD}`, for example `admin:admin888`. The password may contain colons, the first colon separates it from the username.

Enable it with the `--auth` command-line parameter:

```shell
zhang serve /path/to/ledger --auth admin:admin888
```

or with the `ZHANG_AUTH` environment variable, which suits Docker:

```shell
docker run --name zhang -e "ZHANG_AUTH=admin:admin888" kilerd/zhang:latest
```

:::note
Command-line parameters have priority over environment variables: if both are provided, the command-line parameter is used. A value without a colon is ignored, and the password method stays disabled.
:::

The credentials are entered on the login page, not in a browser popup. Changing `ZHANG_AUTH` signs out every session that was created with the previous credentials.

### Scripts and other HTTP clients

Clients that are not browsers can keep sending the credentials as an HTTP Basic `Authorization` header with every request:

```shell
curl -u admin:admin888 http://localhost:8000/api/info
```

A session token (the value of the `zhang_session` cookie, or the token the [mobile app](#mobile-app-sign-in) receives) is accepted as an `Authorization: Bearer <token>` header too.

Requests to `/api/*` without a valid session or `Authorization` header are answered with `401` and the JSON body `{"message": "unauthorized"}`.

## Passkeys

Passkeys let you sign in with Face ID, Touch ID, Windows Hello, your phone or a security key instead of a password. Enable them with the `--passkey` command-line parameter or the `ZHANG_PASSKEY` environment variable:

```shell
docker run --name zhang -e "ZHANG_PASSKEY=a-long-random-secret" kilerd/zhang:latest
```

The value of `ZHANG_PASSKEY` is the **registration secret**: whoever knows it can register a passkey without being signed in. Choose a long random value and keep it private. It is not needed to sign in.

### Registering the first passkey

1. Start Zhang Accounting with `ZHANG_PASSKEY` set and open the web UI.
2. As no passkey is registered yet, the login page offers to **Set up a passkey**.
3. Enter the registration secret and, optionally, a name for the passkey.
4. Confirm with your device. You are signed in, and next time you use **Sign in with passkey**.

### Adding more passkeys

Once signed in, open **Settings → Passkeys** and choose **Add passkey** to create a passkey on the current device, no secret needed. To sign in on another device for the first time, use a passkey that syncs to it (for example through iCloud Keychain or Google Password Manager), use your phone through the browser's "use another device" option, or sign in with the password if it is enabled, then add a passkey on that device.

### Removing passkeys

Remove a passkey from **Settings → Passkeys**. The sessions that were signed in with it end immediately. While the password method is disabled, the last passkey cannot be removed, so that you are not locked out.

Removing a passkey from the ledger does not delete it from your device or password manager, delete it there too if you no longer need it.

### Where passkeys are stored

The registered passkeys are stored in `.zhang/passkeys.json` at the root of the ledger, through the configured data source (local files, S3, WebDAV or GitHub), so they survive restarts and redeployments. The file holds public keys only, but keep it with the ledger and include it in your backups. If it is deleted, register a passkey again with the registration secret.

Changing `ZHANG_PASSKEY` does not remove the passkeys that are already registered. If the secret leaked, change it and check the list in **Settings → Passkeys**.

### Domain name and reverse proxies

Browsers only allow passkeys on a domain name served over HTTPS, or on `localhost`. They do not work when the web UI is opened through an IP address such as `http://192.168.1.10:8000`.

A passkey is bound to its **relying party ID**, the domain it was created for. By default, Zhang Accounting uses the host of the request, as seen by the browser: the `X-Forwarded-Host` and `X-Forwarded-Proto` headers of a [reverse proxy](#reverse-proxies) take precedence over the `Host` header. Most proxies and hosting platforms set them, so a custom domain usually works without any configuration.

When the proxy does not forward them, or to share passkeys between subdomains, set them explicitly:

- `ZHANG_PASSKEY_ORIGIN`: the address the web UI is opened at, for example `https://zhang.example.com`. When it is set, the relying party ID defaults to its host.
- `ZHANG_PASSKEY_RP_ID`: the relying party ID, for example `example.com`. It must be the host of the origin or one of its parent domains.

```shell
docker run --name zhang \
  -e "ZHANG_PASSKEY=a-long-random-secret" \
  -e "ZHANG_PASSKEY_ORIGIN=https://zhang.example.com" \
  kilerd/zhang:latest
```

Passkeys created for one domain cannot be used on another one: after moving the instance to a new domain, sign in with the password or register a passkey again with the registration secret.

## Sessions

Signing in sets a `zhang_session` cookie, valid for 30 days. It is `HttpOnly` and `SameSite=Lax`, and marked `Secure` when the browser reaches the server over HTTPS (as reported by the `X-Forwarded-Proto` header of a [reverse proxy](#reverse-proxies)).

Sessions are signed with a secret key. Set it with the `ZHANG_SESSION_SECRET` environment variable to keep everyone signed in across restarts and redeployments:

```shell
docker run --name zhang \
  -e "ZHANG_AUTH=admin:admin888" \
  -e "ZHANG_SESSION_SECRET=$(openssl rand -hex 32)" \
  kilerd/zhang:latest
```

Without `ZHANG_SESSION_SECRET`, a random key is generated every time the server starts, so a restart signs every browser out. Changing the secret signs every browser out as well.

## Mobile app sign-in

A mobile app cannot use the passkeys of an arbitrary domain by itself, so it signs in through the login page of the server in the system browser (`ASWebAuthenticationSession` on iOS, Custom Tabs on Android), where passkeys and the password work as on the web, and receives the session through a one-time code:

1. The app creates a random code verifier and a random state, and opens `https://zhang.example.com/login?return_to=zhang-app://auth/callback&code_challenge=…&code_challenge_method=S256&state=…`, where `code_challenge` is the base64url SHA-256 of the code verifier ([PKCE](https://www.rfc-editor.org/rfc/rfc7636), URL-encode `return_to` when it carries a query of its own).
2. The login page says **Signing in to the app at zhang-app://auth** (the scheme and host of `return_to`), and you sign in with a passkey or the password, or register the first passkey. When the browser is already signed in, the page asks **Sign in to the app as <user>?** instead, naming the scheme and host the code will be sent to (`zhang-app://auth`), and goes on only after you click **Continue**.
3. The login page shows **Returning to the app…**, asks the server for a one-time code with `POST /api/auth/app/code`, passing the challenge and the state on, and opens `zhang-app://auth/callback?code=…&state=…`.
4. The app checks that the state is the one it sent, sends the code and its code verifier to `POST /api/auth/app/exchange` and receives the session token, which it sends as `Authorization: Bearer <token>` with every request.

| Endpoint | Needs | Request | Response |
| --- | --- | --- | --- |
| `POST /api/auth/app/code` | a session (cookie or Bearer token) | `{"return_to": "zhang-app://auth/callback", "code_challenge": "…", "code_challenge_method": "S256", "state": "…"}` | `{"data": {"code": "…", "redirect": "zhang-app://auth/callback?code=…&state=…"}}` |
| `POST /api/auth/app/exchange` | nothing, the code and its verifier are the credential | `{"code": "…", "code_verifier": "…"}` | `{"data": {"token": "…", "expires_at": "2026-11-09T08:00:00Z", "user": "admin"}}` |

`GET /api/auth/status` reports `"app_login": true`, `"app_login_pkce": true` and the allowed schemes in `"app_return_schemes"`, so an app can tell whether the server supports this, and whether it takes PKCE and echoes the state. An unknown, expired or already used code is answered with `401` and `{"message": "invalid or expired code"}`; a `return_to` of a scheme that is not allowed with `400`.

`code_challenge`, `code_challenge_method` and `state` are optional, so apps that send none keep working; their codes are exchanged without a verifier.

- The only challenge method is `S256`. A `code_challenge` with `plain`, with another method, or without a method (which means `plain`) gets no code: `400` with `` {"message": "code_challenge_method must be `S256`"} ``, and the login page shows the error. The challenge is the 43-character base64url of 32 bytes.
- A code issued with a challenge is exchanged only with a `code_verifier` (43 to 128 characters of `A-Z`, `a-z`, `0-9`, `-`, `.`, `_`, `~`) whose SHA-256 is the challenge. A code issued without a challenge is refused when a `code_verifier` comes with it: the challenge was lost on the way. Empty parameters count as absent, on both endpoints.
- A missing or wrong verifier is answered like an unknown code, `401` and `{"message": "invalid or expired code"}`, and uses the code up as well: a code cannot be tried with one verifier after another, and the answer does not tell whether the code existed.
- `state` (at most 512 bytes) is echoed as it is. When it is given, `return_to` must not carry a `state` parameter of its own.

The app URL must use the `zhang-app` scheme. To allow other schemes, for example for a build of the app with its own scheme, list them, comma-separated, in the `ZHANG_APP_RETURN_SCHEMES` environment variable. Schemes of the browser itself (`http`, `https`, `ws`, `wss`, `ftp`, `javascript`, `data`, `file`, `blob`, `about`, `vbscript`) are never allowed: the server logs a warning and ignores them.

```shell
docker run --name zhang \
  -e "ZHANG_PASSKEY=a-long-random-secret" \
  -e "ZHANG_SESSION_SECRET=$(openssl rand -hex 32)" \
  -e "ZHANG_APP_RETURN_SCHEMES=my-zhang-app" \
  kilerd/zhang:latest
```

Security notes:

- A code can be exchanged once, within 60 seconds, and is bound to the session that asked for it: it stops working when that session ends (for example because its passkey was removed). Codes are kept in memory, so a restart drops the pending ones.
- Another app on the same device can register the `zhang-app` scheme too. PKCE protects a sign-in the real app started: if that app receives the redirect, it gets the code but not the code verifier, which never left the real app, so it cannot exchange the code; and the state lets the real app refuse a redirect that does not answer its own sign-in.
- PKCE cannot tell which app started a sign-in. An app registered for the scheme can start a sign-in of its own, with its own verifier, and gets a session if you sign in on that page or click **Continue** (client impersonation, [RFC 8252 section 8.6](https://www.rfc-editor.org/rfc/rfc8252#section-8.6)). This is why a browser that is already signed in asks before it hands its session to an app: sign in or click **Continue** only when you just started signing in from the app yourself, and check the scheme and host the page shows. The real app opens the login page in a private browser session, so it normally sees the login form, not the question.
- Only app URLs of the allowed schemes are returned to, so the login page cannot be used to redirect the browser to another web site.
- The pages of the web UI are sent with `X-Frame-Options: DENY` and `Content-Security-Policy: frame-ancestors 'none'`, so another site cannot show the login page in a frame and trick you into clicking **Continue**.
- Failed exchanges count as [failed sign-in attempts](#failed-sign-in-attempts).
- The token is the session token of the browser: it lasts as long as the browser session (30 days from the sign-in) and ends in the same cases, when `ZHANG_AUTH` or `ZHANG_SESSION_SECRET` changes or its passkey is removed. Signing out (in the browser or in the app) does not revoke a token that was handed off, as sessions are not stored on the server; to end every session, change `ZHANG_SESSION_SECRET`.
- Set `ZHANG_SESSION_SECRET`, otherwise every restart signs the app out as well.

## Failed sign-in attempts

To slow down password guessing, failed attempts at the password login, at the passkey registration secret and at exchanging an [app sign-in](#mobile-app-sign-in) code are counted. After 5 failed attempts within 15 minutes from the same address, or 50 from all addresses together, further attempts are refused with `429 Too Many Requests` (and a `Retry-After` header) until the 15 minutes have passed, even with the right password. A successful sign-in resets the count of its address. Browsers that are already signed in, and passkey sign-ins, are not affected.

The address is the one the [reverse proxy](#reverse-proxies) reports in `X-Forwarded-For`, or the address of the connection without a proxy. The counts are kept in memory, so they start over when the server restarts.

## Reverse proxies

Behind a reverse proxy, Zhang Accounting takes the address of the browser, and the host and scheme it opened, from the rightmost entry of the `X-Forwarded-For`, `X-Forwarded-Host` and `X-Forwarded-Proto` headers: the entry the proxy appended, while the ones before it are whatever the browser sent. This is correct behind a single proxy, such as the edge of Railway, so there is nothing to configure there. Behind several proxies, or when the host or scheme passkeys see is wrong, set `ZHANG_PASSKEY_ORIGIN` (and `ZHANG_PASSKEY_RP_ID`), see [Domain name and reverse proxies](#domain-name-and-reverse-proxies). For ready-to-use Nginx, Caddy, and Traefik configurations (including SSE live-reload streaming), see [Production Deployment](/deployment/production/#reverse-proxy-and-https).

## Troubleshooting

- **The web UI opens without a login page**: neither `ZHANG_AUTH` nor `ZHANG_PASSKEY` reached the server. With Docker, check the `-e` options; `ZHANG_AUTH` needs the `{USERNAME}:{PASSWORD}` format.
- **"Incorrect username or password"**: check the value of `ZHANG_AUTH`, the username and the password are both case-sensitive.
- **Signed out after every restart**: set `ZHANG_SESSION_SECRET`.
- **The login page comes back right after signing in**: the browser did not keep the session cookie. Behind a proxy that sets `X-Forwarded-Proto: https`, the cookie is `Secure` and only kept over HTTPS; open the web UI through HTTPS.
- **Passkeys are not offered, or the browser rejects them**: open the web UI through its domain name (or `localhost`) over HTTPS, and when it runs behind a proxy that does not forward the host, set `ZHANG_PASSKEY_ORIGIN`.
- **"The registration secret is incorrect"**: enter the exact value of `ZHANG_PASSKEY` the server was started with.
- **The app sign-in answers "the scheme … of return_to is not allowed"**: add the scheme of the app URL to `ZHANG_APP_RETURN_SCHEMES`.
- **"too many attempts, try again in N minutes"**: too many failed attempts were made, see [Failed sign-in attempts](#failed-sign-in-attempts). Wait, or restart the server to clear the counts.

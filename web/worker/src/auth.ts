// Who may use the Worker: a user Cloudflare Access let through (its signed JWT verified here, not
// merely present), or a client holding the bearer token. Shared by the relay and /sync/v1.
import { createRemoteJWKSet, jwtVerify, type JWTVerifyGetKey } from "jose";
import type { Env } from "./env";

export interface Identity {
  email: string | null;
  via: "access" | "token";
}

const keySets = new Map<string, JWTVerifyGetKey>();

function keySet(teamDomain: string): JWTVerifyGetKey {
  let set = keySets.get(teamDomain);
  if (!set) {
    set = createRemoteJWKSet(new URL(`${teamDomain.replace(/\/$/, "")}/cdn-cgi/access/certs`));
    keySets.set(teamDomain, set);
  }
  return set;
}

function cookie(request: Request, name: string): string | null {
  const header = request.headers.get("Cookie") ?? "";
  for (const part of header.split(";")) {
    const [key, ...rest] = part.trim().split("=");
    if (key === name) return rest.join("=");
  }
  return null;
}

/** Constant-time comparison, so the token cannot be guessed a byte at a time. */
export function sameSecret(a: string, b: string): boolean {
  const encoder = new TextEncoder();
  const x = encoder.encode(a);
  const y = encoder.encode(b);
  let diff = x.length ^ y.length;
  for (let i = 0; i < Math.max(x.length, y.length); i++) diff |= (x[i] ?? 0) ^ (y[i] ?? 0);
  return diff === 0;
}

/** The token a request carries: a bearer header, `x-relay-token`, `?token=` (a WebSocket can set no header), or the envelope's own. */
export function presentedToken(request: Request, envelopeToken?: string | null): string | null {
  const bearer = request.headers.get("Authorization");
  if (bearer?.startsWith("Bearer ")) return bearer.slice(7);
  return (
    request.headers.get("x-relay-token") ?? new URL(request.url).searchParams.get("token") ?? envelopeToken ?? null
  );
}

export async function authenticate(
  request: Request,
  env: Env,
  envelopeToken?: string | null,
  verify: (jwt: string) => Promise<{ email?: unknown }> = async (jwt) => {
    const { payload } = await jwtVerify(jwt, keySet(env.ACCESS_TEAM_DOMAIN ?? ""), {
      issuer: env.ACCESS_TEAM_DOMAIN?.replace(/\/$/, ""),
      audience: env.ACCESS_AUD,
    });
    return payload as { email?: unknown };
  },
): Promise<Identity | Response> {
  if (env.ACCESS_TEAM_DOMAIN && env.ACCESS_AUD) {
    const jwt = request.headers.get("Cf-Access-Jwt-Assertion") ?? cookie(request, "CF_Authorization");
    if (jwt) {
      try {
        const payload = await verify(jwt);
        return { email: typeof payload.email === "string" ? payload.email : null, via: "access" };
      } catch {
        // Not valid: fall through to the token.
      }
    }
  }
  const token = presentedToken(request, envelopeToken);
  if (env.RELAY_TOKEN && token && sameSecret(token, env.RELAY_TOKEN)) {
    return { email: null, via: "token" };
  }
  return Response.json({ error: "unauthorized" }, { status: 401 });
}

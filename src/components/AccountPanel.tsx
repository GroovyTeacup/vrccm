import { useEffect, useRef, useState } from "react";

import { authAccount, authLogin, authLogout, authTwoFactor } from "../api";
import type { Account } from "../types";
import { withLaunchIdSuspended } from "../useOwnUserId";

/** How each challenge reads to a person. */
const CHALLENGE_HINT: Record<string, string> = {
  totp: "Enter the code from your authenticator app.",
  emailOtp: "VRChat emailed you a code. Enter it below.",
  otp: "Enter one of your 2FA recovery codes.",
};

const CHALLENGE_LABEL: Record<string, string> = {
  totp: "Authenticator code",
  emailOtp: "Email code",
  otp: "Recovery code",
};

type Stage =
  | { kind: "loading" }
  | { kind: "signedOut" }
  | { kind: "signedIn"; account: Account }
  | { kind: "challenge"; requires: string[] };

/**
 * Sign in to VRChat, in the app.
 *
 * The password is held only for the round trip that turns it into an `auth`
 * cookie: Rust persists the cookie, never the credentials. An account without
 * app-based 2FA is emailed a code on every new device, which is the normal path
 * rather than an error, so the code step is a first-class stage.
 */
export function AccountPanel({ busy, runAuth, onSessionExpired }: {
  busy: boolean;
  runAuth: <T>(action: () => Promise<T>) => Promise<T>;
  onSessionExpired: () => void;
}) {
  const [stage, setStage] = useState<Stage>({ kind: "loading" });
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const codeRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    let cancelled = false;
    authAccount()
      .then((account) => {
        if (cancelled) {
          return;
        }
        if (!account) onSessionExpired();
        setStage(account ? { kind: "signedIn", account } : { kind: "signedOut" });
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setError(reason instanceof Error ? reason.message : String(reason));
          setStage({ kind: "signedOut" });
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // The code box is the only thing to do once a challenge is showing.
  useEffect(() => {
    if (stage.kind === "challenge") {
      codeRef.current?.focus();
    }
  }, [stage]);

  async function signIn() {
    if (busy) return;
    setError(null);
    try {
      // VRChat lists the preferred challenge method first.
      const result = await runAuth(() =>
        stage.kind === "challenge" ? authTwoFactor(stage.requires[0], code) : authLogin(username, password),
      );
      if (result.account) {
        setStage({ kind: "signedIn", account: result.account });
      } else if (result.requiresTwoFactor.length > 0) {
        setStage({ kind: "challenge", requires: result.requiresTwoFactor });
      } else {
        setError("VRChat did not finish signing in. Try again.");
      }
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setPassword("");
      setCode("");
    }
  }

  async function signOut() {
    if (busy) return;
    setError(null);
    try {
      // Local logout precedes the remote reply. Keep launches anonymous until
      // runAuth has reconciled which session actually survived.
      await withLaunchIdSuspended(() => runAuth(authLogout));
      setStage({ kind: "signedOut" });
      setPassword("");
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  if (stage.kind === "loading") {
    return <p className="hint">Checking your VRChat session…</p>;
  }

  if (stage.kind === "signedIn") {
    const name = stage.account.displayName || stage.account.userId;
    return (
      <div className="account">
        <div className="account-row">
          <span className="account-dot" aria-hidden="true" />
          <span className="account-name">{name}</span>
          <button type="button" className="secondary" disabled={busy} onClick={() => void signOut()}>
            Sign out
          </button>
        </div>
        {error ? <p className="banner">{error}</p> : null}
      </div>
    );
  }

  if (stage.kind === "challenge") {
    const kind = stage.requires[0];
    const label = CHALLENGE_LABEL[kind] ?? "Code";
    return (
      <form
        className="account"
        onSubmit={(event) => {
          event.preventDefault();
          void signIn();
        }}
      >
        <p className="hint">{CHALLENGE_HINT[kind] ?? "Enter the code VRChat asked for."}</p>
        <label>
          {label}
          <input
            ref={codeRef}
            value={code}
            autoComplete="one-time-code"
            inputMode="numeric"
            spellCheck={false}
            onChange={(event) => setCode(event.target.value)}
          />
        </label>
        <div className="action-row">
          <button type="submit" className="primary" disabled={busy || !code.trim()}>
            Continue
          </button>
          <button type="button" className="secondary" disabled={busy} onClick={() => setStage({ kind: "signedOut" })}>
            Cancel
          </button>
        </div>
        {error ? <p className="banner">{error}</p> : null}
      </form>
    );
  }

  return (
    <form
      className="account"
      onSubmit={(event) => {
        event.preventDefault();
        void signIn();
      }}
    >
      <div className="account-disclaimer">
        <p className="account-disclaimer-title">Signing in is optional</p>
        <p className="hint">
          Your password becomes a session cookie and is never stored.
        </p>
        <p className="hint">
          Worlds, tags, visits, the gallery and launching into non-public instances all work signed out. You need a
          session to <strong>search VRChat by world name</strong> and to <strong>upload pictures</strong> to your
          VRChat gallery.
        </p>
        <p className="hint">
        More signed-in features will be available later, but the app will always be local-first.
        </p>
      </div>
      <label>
        Username or email
        <input
          value={username}
          autoComplete="username"
          spellCheck={false}
          onChange={(event) => setUsername(event.target.value)}
        />
      </label>
      <label>
        Password
        <input
          type="password"
          value={password}
          autoComplete="current-password"
          onChange={(event) => setPassword(event.target.value)}
        />
      </label>
      <div className="action-row">
        <button type="submit" className="primary" disabled={busy || !username.trim() || !password}>
          Sign in
        </button>
      </div>
      {error ? <p className="banner">{error}</p> : null}
    </form>
  );
}

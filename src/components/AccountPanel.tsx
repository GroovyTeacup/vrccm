import { useEffect, useRef, useState } from "react";

import { authAccount, authLogin, authLogout, authTwoFactor } from "../api";
import type { Account } from "../types";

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
export function AccountPanel({ onSignedIn }: { onSignedIn: () => void }) {
  const [stage, setStage] = useState<Stage>({ kind: "loading" });
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const codeRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    let cancelled = false;
    authAccount()
      .then((account) => {
        if (cancelled) {
          return;
        }
        setStage(account ? { kind: "signedIn", account } : { kind: "signedOut" });
      })
      .catch(() => {
        // A failure to check is indistinguishable from being signed out.
        if (!cancelled) {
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
    setBusy(true);
    setError(null);
    try {
      const result = await authLogin(username, password);
      setPassword("");
      if (result.account) {
        setStage({ kind: "signedIn", account: result.account });
        onSignedIn();
      } else if (result.requiresTwoFactor.length > 0) {
        setStage({ kind: "challenge", requires: result.requiresTwoFactor });
      } else {
        setError("VRChat did not finish signing in. Try again.");
      }
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function submitCode() {
    if (stage.kind !== "challenge") {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      // VRChat lists every method it will accept; the first is the one it
      // expects, so answering that keeps the UI to a single field.
      const kind = stage.requires[0];
      const result = await authTwoFactor(kind, code);
      setCode("");
      if (result.account) {
        setStage({ kind: "signedIn", account: result.account });
        onSignedIn();
      } else if (result.requiresTwoFactor.length > 0) {
        setStage({ kind: "challenge", requires: result.requiresTwoFactor });
      } else {
        setError("That did not complete the sign-in. Try again.");
      }
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function signOut() {
    setBusy(true);
    setError(null);
    try {
      await authLogout();
      setStage({ kind: "signedOut" });
      setPassword("");
      onSignedIn();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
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
          void submitCode();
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

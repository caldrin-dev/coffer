// coffer pages: WebAuthn glue for enrollment, sign-in and adding a passkey,
// the copy buttons, and reporting errors to coffer's own log. Served as
// /static/coffer.js; pages carry no inline script.
'use strict';

(() => {
  // --- reporting -------------------------------------------------------------

  // The server trusts none of this, and cleans and limits it again. Reports go
  // to coffer alone. A message must never hold an amount or a name: errors
  // from coffer's own code are about the code, and text from the page or the
  // server stays out of them.
  const REPORT_PATH = '/browser-reports';
  const MAX_REPORTS = 5;
  const MAX_MESSAGE = 200;
  const MAX_PATH = 512;
  let reports = 0;

  // A script's path without what follows it, or 'other' for any other origin.
  const scriptPath = (address) => {
    if (!address) return '';
    try {
      const url = new URL(address, window.location.href);
      if (url.origin !== window.location.origin) return 'other';
      return url.pathname.slice(0, MAX_PATH);
    } catch (_) {
      return 'other';
    }
  };

  // Never throws and never rejects: a failure to report changes nothing.
  const report = (kind, message, where = {}) => {
    try {
      if (reports >= MAX_REPORTS) return;
      reports += 1;
      const body = JSON.stringify({
        kind,
        // By characters: cutting a pair in two would leave half a character.
        message: Array.from(String(message)).slice(0, MAX_MESSAGE).join(''),
        script: scriptPath(where.script),
        line: Number.isInteger(where.line) && where.line >= 0 ? where.line : 0,
        column: Number.isInteger(where.column) && where.column >= 0 ? where.column : 0,
        // The path alone: never the query or the fragment.
        page: window.location.pathname.slice(0, MAX_PATH),
      });
      const blob = new Blob([body], { type: 'application/json' });
      if (navigator.sendBeacon && navigator.sendBeacon(REPORT_PATH, blob)) return;
      fetch(REPORT_PATH, {
        method: 'POST',
        credentials: 'omit',
        keepalive: true,
        headers: { 'Content-Type': 'application/json' },
        body,
      }).catch(() => {});
    } catch (_) {
      // Nothing to do: see above.
    }
  };

  // The name and text of something thrown; only an Error's, as anything else
  // could be data.
  const describe = (thrown) => (
    thrown instanceof Error ? `${thrown.name}: ${thrown.message}` : 'a value that is not an error'
  );

  window.addEventListener('error', (event) => {
    report('error', event.message, {
      script: event.filename,
      line: event.lineno,
      column: event.colno,
    });
  });
  window.addEventListener('unhandledrejection', (event) => {
    report('unhandled_rejection', describe(event.reason));
  });

  // For the other script of a page: plaid-link.js.
  window.coffer = Object.freeze({ report });

  // --- base64url <-> ArrayBuffer -------------------------------------------

  const fromB64u = (text) => {
    const b64 = text.replace(/-/g, '+').replace(/_/g, '/');
    const padded = b64 + '='.repeat((4 - (b64.length % 4)) % 4);
    const bin = atob(padded);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
    return bytes.buffer;
  };

  const toB64u = (buffer) => {
    const bytes = new Uint8Array(buffer);
    let bin = '';
    for (const byte of bytes) bin += String.fromCharCode(byte);
    return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  };

  // --- requests --------------------------------------------------------------

  const show = (text, ok) => {
    const result = document.getElementById('result');
    if (!result) return;
    result.textContent = text;
    result.className = ok ? 'ok' : 'error';
  };

  const post = async (path, body, csrf) => {
    const headers = { 'Content-Type': 'application/json' };
    if (csrf) headers['X-CSRF-Token'] = csrf;
    const response = await fetch(path, {
      method: 'POST',
      credentials: 'same-origin',
      headers,
      body: JSON.stringify(body),
    });
    let data = {};
    try {
      data = await response.json();
    } catch (_) {
      data = {};
    }
    if (!response.ok) {
      const refused = new Error(data.detail || data.title || `HTTP ${response.status}`);
      refused.status = response.status;
      throw refused;
    }
    return data;
  };

  // --- WebAuthn ---------------------------------------------------------------

  // Leaves `options` as received, so a refused creation can be asked for again.
  const createCredential = async (options) => {
    const received = options.publicKey;
    const publicKey = {
      ...received,
      challenge: fromB64u(received.challenge),
      user: { ...received.user, id: fromB64u(received.user.id) },
      excludeCredentials: (received.excludeCredentials || [])
        .map((excluded) => ({ ...excluded, id: fromB64u(excluded.id) })),
    };
    const cred = await navigator.credentials.create({ publicKey });
    return {
      id: cred.id,
      rawId: toB64u(cred.rawId),
      type: cred.type,
      response: {
        attestationObject: toB64u(cred.response.attestationObject),
        clientDataJSON: toB64u(cred.response.clientDataJSON),
        transports: cred.response.getTransports ? cred.response.getTransports() : undefined,
      },
      extensions: cred.getClientExtensionResults(),
    };
  };

  const getAssertion = async (options) => {
    const publicKey = options.publicKey;
    publicKey.challenge = fromB64u(publicKey.challenge);
    for (const cred of publicKey.allowCredentials || []) cred.id = fromB64u(cred.id);
    const cred = await navigator.credentials.get({ publicKey });
    const response = cred.response;
    return {
      id: cred.id,
      rawId: toB64u(cred.rawId),
      type: cred.type,
      response: {
        authenticatorData: toB64u(response.authenticatorData),
        clientDataJSON: toB64u(response.clientDataJSON),
        signature: toB64u(response.signature),
        userHandle: response.userHandle ? toB64u(response.userHandle) : null,
      },
      extensions: cred.getClientExtensionResults(),
    };
  };

  const value = (id) => {
    const field = document.getElementById(id);
    return field ? field.value : '';
  };

  // A failed ceremony, for the log. The server's own text stays out: its status
  // says as much, and the text is written for the person at the keyboard.
  const reportCeremony = (name, error) => {
    const what = error.status ? `the server answered ${error.status}` : describe(error);
    report('passkey', `${name}: ${what}`);
  };

  // What a failed ceremony says: the server's own words, never the browser's.
  const said = (error) => {
    if (error.status) return error.message;
    if (error.name === 'NotAllowedError' || error.name === 'AbortError') {
      return 'Not confirmed, nothing was changed.';
    }
    if (error.name === 'InvalidStateError') return 'This device already holds a passkey of yours.';
    return 'That did not work. Reload the page and try again.';
  };

  // A page the browser brings back can come as it was left, or loaded anew with its buttons
  // still disabled (Firefox): either way they work again.
  // The event also ends a page's first load, which can come after a press: a button whose
  // ceremony runs then stays disabled.
  const running = new WeakSet();
  const usableWhenBack = (button) => {
    window.addEventListener('pageshow', (event) => {
      if (event.persisted || !running.has(button)) letGo(button);
    });
  };

  // Disables a button for as long as its ceremony runs.
  const hold = (button) => {
    running.add(button);
    button.disabled = true;
  };

  const letGo = (button) => {
    running.delete(button);
    button.disabled = false;
  };

  // Runs `ceremony` behind a button: disables it from then on, but for an error, which it
  // shows and reports.
  const guarded = (button, name, ceremony) => {
    usableWhenBack(button);
    button.addEventListener('click', async () => {
      hold(button);
      try {
        await ceremony();
      } catch (error) {
        show(said(error), false);
        letGo(button);
        reportCeremony(name, error);
      }
    });
  };

  const go = (done) => {
    window.location.assign(done.redirect);
  };

  // --- pages ------------------------------------------------------------------

  const setupEnrollment = () => {
    const button = document.getElementById('enroll');
    if (!button) return;
    // The link's token is the last path segment: /setup/<token> or /invite/<token>.
    const token = window.location.pathname.split('/').filter(Boolean).pop();
    guarded(button, 'enroll', async () => {
      const begun = await post('/auth/enroll/begin', {
        token,
        username: value('username'),
        display_name: value('display-name'),
      });
      show('Create the passkey on this device…', true);
      const credential = await createCredential(begun.options);
      const done = await post('/auth/enroll/finish', {
        ceremony: begun.ceremony,
        label: value('label') || 'passkey',
        credential,
      });
      go(done);
    });
  };

  const setupLogin = () => {
    const button = document.getElementById('login');
    if (!button) return;
    // On the page the phone app opens, the passkey signs that app in and not this browser. The
    // answer then leads back to the app and holds its code: it goes nowhere else.
    const page = button.dataset.appPage;
    const ceremony = page ? '/auth/app' : '/auth/login';
    guarded(button, 'sign-in', async () => {
      const begun = await post(`${ceremony}/begin`, { page, username: value('username') });
      show('Confirm with your passkey…', true);
      const credential = await getAssertion(begun.options);
      const done = await post(`${ceremony}/finish`, { ceremony: begun.ceremony, credential });
      if (page) show('Signed in. Going back to the app…', true);
      go(done);
    });
  };

  // How long the server keeps a begun ceremony and its check.
  const CEREMONY_MILLISECONDS = 120000;

  // Some browsers (Safari) open one passkey prompt per click, and refuse to create the new
  // passkey right after the check. This offers one button that runs `create` from a fresh
  // click, for as long as the check is good; after that `start` works again.
  const offerCreate = (start, expiresAt, create) => {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = start.className;
    button.textContent = 'Create the new passkey';
    let timer = 0;
    const withdraw = (message) => {
      window.clearTimeout(timer);
      button.remove();
      letGo(start);
      show(message, false);
    };
    const expire = () => {
      // A prompt still open decides for itself: the server refuses a late answer.
      if (button.disabled) return;
      withdraw('That took too long. Press “Add a passkey” to start again.');
    };
    button.addEventListener('click', async () => {
      if (Date.now() >= expiresAt) {
        expire();
        return;
      }
      button.disabled = true;
      try {
        await create();
        window.clearTimeout(timer);
        button.remove();
      } catch (error) {
        reportCeremony('add passkey', error);
        if (error.name !== 'NotAllowedError') {
          withdraw(said(error));
          return;
        }
        button.disabled = false;
        show('The passkey was not created. Press “Create the new passkey” to try again.', false);
        if (Date.now() >= expiresAt) expire();
      }
    });
    timer = window.setTimeout(expire, Math.max(0, expiresAt - Date.now()));
    start.after(button);
    show('Your passkey is confirmed. Press “Create the new passkey” to go on.', true);
  };

  const setupAddPasskey = () => {
    const button = document.getElementById('add-passkey');
    if (!button) return;
    const csrf = button.dataset.csrf;
    guarded(button, 'add passkey', async () => {
      const label = value('passkey-label') || 'passkey';
      const expiresAt = Date.now() + CEREMONY_MILLISECONDS;
      const begun = await post('/auth/passkeys/begin', { label }, csrf);
      show('First confirm with a passkey you already have…', true);
      const check = await answer(begun.check);
      const create = async () => {
        show('Now create the new passkey on this device…', true);
        const credential = await createCredential(begun.options);
        const done = await post(
          '/auth/passkeys/finish',
          { ceremony: begun.ceremony, label, credential, check },
          csrf,
        );
        go(done);
      };
      try {
        await create();
      } catch (error) {
        // A refusal for want of a click looks like any other of the browser's.
        if (error.name !== 'NotAllowedError') throw error;
        reportCeremony('add passkey', error);
        offerCreate(button, expiresAt, create);
      }
    });
  };

  const answer = async (check) => ({
    ceremony: check.ceremony,
    credential: await getAssertion(check.options),
  });

  // Forms whose action needs the passkey again. The form is first sent as it stands with
  // `passkey_check` set to `ask`, which changes nothing and answers a challenge for exactly
  // that, or null when it needs none; then it is submitted with the answer. What the server
  // would refuse is refused then, and shown here with the form as it was filled in.
  const setupPasskeyChecks = () => {
    for (const form of document.querySelectorAll('form[data-passkey-check]')) {
      form.addEventListener('submit', async (event) => {
        event.preventDefault();
        const button = form.querySelector('button[type="submit"]');
        if (button.disabled) return;
        hold(button);
        try {
          const fields = new URLSearchParams(new FormData(form));
          fields.set('passkey_check', 'ask');
          const response = await fetch(form.getAttribute('action'), {
            method: 'POST',
            credentials: 'same-origin',
            // A refusal comes back to be shown here, and the form stays as it is.
            headers: { Accept: 'application/json' },
            body: fields,
          });
          const type = response.headers.get('Content-Type') || '';
          let sent = '';
          if (type.includes('json')) {
            const asked = await response.json();
            if (!response.ok) {
              const refused = new Error(asked.detail || asked.title || `HTTP ${response.status}`);
              refused.status = response.status;
              throw refused;
            }
            if (asked.check) {
              show('Confirm with your passkey…', true);
              sent = JSON.stringify(await answer(asked.check));
            }
          }
          let field = form.querySelector('input[name="passkey_check"]');
          if (!field) {
            field = document.createElement('input');
            field.type = 'hidden';
            field.name = 'passkey_check';
            form.append(field);
          }
          field.value = sent;
          form.submit();
        } catch (error) {
          show(said(error), false);
          document.getElementById('result')?.scrollIntoView({ block: 'center' });
          reportCeremony('passkey check', error);
          letGo(button);
        }
      });
      usableWhenBack(form.querySelector('button[type="submit"]'));
    }
  };

  const setupCopy = () => {
    for (const button of document.querySelectorAll('button[data-copy]')) {
      button.addEventListener('click', async () => {
        const source = document.getElementById(button.dataset.copy);
        if (!source) return;
        try {
          await navigator.clipboard.writeText(source.textContent);
          button.textContent = 'Copied';
        } catch (_) {
          button.textContent = 'Copy failed: select and copy by hand';
        }
      });
    }
  };

  document.addEventListener('DOMContentLoaded', () => {
    setupEnrollment();
    setupLogin();
    setupAddPasskey();
    setupPasskeyChecks();
    setupCopy();
  });
})();

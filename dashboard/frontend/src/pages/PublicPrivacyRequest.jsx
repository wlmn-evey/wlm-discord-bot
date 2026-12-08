import React, { useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { CheckCircleIcon, ShieldCheckIcon, InformationCircleIcon } from '@heroicons/react/24/outline';
import MemberAtlasShell from '../components/MemberAtlasShell';
import { apiFetch, withGuildQuery } from '../api';

export default function PublicPrivacyRequest() {
  const [searchParams] = useSearchParams();
  const selectedGuildId = searchParams.get('guild_id') || null;
  const [schema, setSchema] = useState(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState(null);

  const [discordUserId, setDiscordUserId] = useState('');
  const [discordUsername, setDiscordUsername] = useState('');
  const [requestType, setRequestType] = useState('');
  const [notes, setNotes] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState(null);
  const [confirmation, setConfirmation] = useState(null);

  const inFlightRef = useRef(false);
  const activeGuildRef = useRef(selectedGuildId);
  const guildEpochRef = useRef(0);

  useEffect(() => {
    document.title = 'Data Rights Request · WLMN';
    activeGuildRef.current = selectedGuildId;
    guildEpochRef.current += 1;
    inFlightRef.current = false;
    setSubmitting(false);
    setSubmitError(null);
    setConfirmation(null);

    const controller = new AbortController();
    setLoading(true);
    setLoadError(null);
    apiFetch('/api/public/privacy/request', {
      suppressUnauthorized: true,
      guildId: selectedGuildId,
      signal: controller.signal,
    })
      .then((data) => {
        if (!controller.signal.aborted) {
          setSchema(data);
          if (data?.request_types?.length > 0) {
            setRequestType(data.request_types[0].value);
          }
        }
      })
      .catch((err) => {
        if (err?.name === 'AbortError' || controller.signal.aborted) return;
        setLoadError(err.message || 'Could not load the request form right now.');
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false);
      });
    return () => {
      controller.abort();
    };
  }, [selectedGuildId]);

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (inFlightRef.current) return;

    setSubmitError(null);
    const cleanedId = discordUserId.trim();
    const isValidSnowflake =
      /^\d{17,19}$/.test(cleanedId) &&
      (() => {
        try {
          const parsed = BigInt(cleanedId);
          return parsed >= BigInt(1) && parsed <= BigInt('9223372036854775807');
        } catch {
          return false;
        }
      })();
    if (!isValidSnowflake) {
      setSubmitError('Please enter your numeric Discord User ID (17 to 19 digits).');
      return;
    }
    if (!requestType) {
      setSubmitError('Please pick what kind of request you would like to make.');
      return;
    }

    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildEpochRef.current;
    inFlightRef.current = true;
    setSubmitting(true);
    try {
      const resp = await apiFetch('/api/public/privacy/request', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: targetGuildId,
        body: JSON.stringify({
          discord_user_id: cleanedId,
          discord_username: discordUsername.trim() || null,
          request_type: requestType,
          notes: notes.trim() || null,
        }),
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildEpochRef.current) return;
      setConfirmation(resp);
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildEpochRef.current) return;
      setSubmitError(err.message || 'We could not submit your request right now.');
    } finally {
      if (startEpoch === guildEpochRef.current) {
        inFlightRef.current = false;
        setSubmitting(false);
      }
    }
  };

  return (
    <MemberAtlasShell activePortal="request" selectedGuildId={selectedGuildId}>
      <div className="wlm-ledger rounded-2xl overflow-hidden divide-y divide-line">
        <header className="wlm-band-sage px-6 py-7 sm:px-8 sm:py-8 space-y-2">
          <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.16em] text-band-sage-accent flex items-center gap-1.5">
            <ShieldCheckIcon className="h-4 w-4" aria-hidden="true" />
            WLMN · Data Rights
          </p>
          <h1 className="font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight text-band-sage-ink">
            {schema?.title || 'Submit a Data Rights Request'}
          </h1>
          <p className="text-sm text-band-sage-muted max-w-2xl leading-relaxed">
            {schema?.intro ||
              'Use this form to ask for a copy of your data, request deletion, or update how we use your data, with no login required.'}
          </p>
        </header>

        <div className="bg-card p-6 sm:p-8 space-y-6">
          {loading && (
            <div className="py-10 text-center text-ink-muted text-sm">
              Loading request options...
            </div>
          )}

          {loadError && (
            <div
              role="alert"
              className="p-4 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm"
            >
              {loadError}
            </div>
          )}

          {confirmation ? (
            <div className="rounded-xl bg-sage-bg border border-sage-border p-6 space-y-4">
              <div className="flex items-start gap-3">
                <CheckCircleIcon
                  className="h-6 w-6 text-sage-ink shrink-0 mt-0.5"
                  aria-hidden="true"
                />
                <div className="space-y-1">
                  <h2 className="font-atlas text-lg font-bold text-sage-ink">Request Received</h2>
                  <p className="text-sm text-ink-secondary leading-relaxed">
                    {confirmation.message}
                  </p>
                </div>
              </div>
              <div className="flex flex-wrap gap-3 pt-2">
                <button
                  type="button"
                  onClick={() => {
                    setConfirmation(null);
                    setNotes('');
                  }}
                  className="wlm-pressable rounded-xl bg-card hover:bg-hover border border-line px-4 py-2 text-sm font-semibold text-ink transition-colors"
                >
                  Submit Another Request
                </button>
                <Link
                  to={withGuildQuery('/legal/privacy', selectedGuildId)}
                  className="wlm-pressable rounded-xl bg-accent-soft hover:bg-accent-soft-hover border border-accent-border px-4 py-2 text-sm font-semibold text-accent-ink transition-colors"
                >
                  Read Privacy Policy
                </Link>
              </div>
            </div>
          ) : (
            schema && (
              <form onSubmit={handleSubmit} className="space-y-5">
                {submitError && (
                  <div
                    role="alert"
                    className="p-3.5 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm"
                  >
                    {submitError}
                  </div>
                )}

                <div>
                  <label htmlFor="dsr-user-id" className="block text-sm font-medium text-ink mb-1.5">
                    Your Discord User ID <span className="text-clay-ink">*</span>
                  </label>
                  <input
                    id="dsr-user-id"
                    type="text"
                    inputMode="numeric"
                    required
                    value={discordUserId}
                    onChange={(e) => setDiscordUserId(e.target.value)}
                    placeholder="e.g. 123456789012345678"
                    className="w-full rounded-xl bg-inset border border-line-strong px-3.5 py-2.5 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  />
                  <p className="mt-1.5 text-xs text-ink-muted">
                    In Discord, turn on{' '}
                    <strong className="text-ink-secondary">
                      Settings → Advanced → Developer Mode
                    </strong>
                    , then click your profile and choose{' '}
                    <strong className="text-ink-secondary">Copy User ID</strong>.
                  </p>
                </div>

                <div>
                  <label
                    htmlFor="dsr-username"
                    className="block text-sm font-medium text-ink mb-1.5"
                  >
                    Discord Username{' '}
                    <span className="text-ink-muted font-normal">(optional)</span>
                  </label>
                  <input
                    id="dsr-username"
                    type="text"
                    maxLength={100}
                    value={discordUsername}
                    onChange={(e) => setDiscordUsername(e.target.value)}
                    placeholder="e.g. alex_wlm"
                    className="w-full rounded-xl bg-inset border border-line-strong px-3.5 py-2.5 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  />
                </div>

                <fieldset className="space-y-2.5">
                  <legend className="text-sm font-medium text-ink mb-1">
                    What would you like us to do? <span className="text-clay-ink">*</span>
                  </legend>
                  {(schema.request_types || []).map((opt) => {
                    const selected = requestType === opt.value;
                    return (
                      <label
                        key={opt.value}
                        className={`flex items-start gap-3 p-3.5 rounded-xl border cursor-pointer transition-colors ${
                          selected
                            ? 'bg-accent-soft border-accent-border text-ink'
                            : 'bg-inset border-line text-ink-secondary hover:border-line-strong hover:bg-hover'
                        }`}
                      >
                        <input
                          type="radio"
                          name="request_type"
                          value={opt.value}
                          checked={selected}
                          onChange={() => setRequestType(opt.value)}
                          className="mt-1 accent-[var(--accent)]"
                        />
                        <div className="space-y-0.5">
                          <span className="block text-sm font-semibold text-ink">{opt.label}</span>
                          <span className="block text-xs text-ink-muted leading-relaxed">
                            {opt.description}
                          </span>
                        </div>
                      </label>
                    );
                  })}
                </fieldset>

                <div>
                  <label htmlFor="dsr-notes" className="block text-sm font-medium text-ink mb-1.5">
                    Additional Details{' '}
                    <span className="text-ink-muted font-normal">
                      (optional, up to 1,000 characters)
                    </span>
                  </label>
                  <textarea
                    id="dsr-notes"
                    rows={4}
                    maxLength={1000}
                    value={notes}
                    onChange={(e) => setNotes(e.target.value)}
                    placeholder="Share anything that helps our team understand or verify your request (for example, what needs correcting or the best way to reach you)."
                    className="w-full rounded-xl bg-inset border border-line-strong px-3.5 py-2.5 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  />
                </div>

                <div className="wlm-inset p-3.5 text-xs text-ink-secondary flex gap-2.5">
                  <InformationCircleIcon
                    className="h-4 w-4 text-accent-ink shrink-0 mt-0.5"
                    aria-hidden="true"
                  />
                  <p>
                    We respond to all requests within{' '}
                    <strong className="text-ink">{schema.response_window_days || 30} days</strong>.
                    Before releasing or deleting data, an administrator will verify your identity to
                    protect your account.
                  </p>
                </div>

                <button
                  type="submit"
                  disabled={submitting}
                  className="wlm-pressable w-full rounded-xl bg-accent hover:bg-accent-hover disabled:opacity-60 px-4 py-3 text-sm font-semibold text-on-accent transition-colors"
                >
                  {submitting ? 'Submitting Request...' : 'Submit Data Request'}
                </button>
              </form>
            )
          )}
        </div>
      </div>
    </MemberAtlasShell>
  );
}

import React, { useEffect, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { CheckCircleIcon, ShieldCheckIcon, InformationCircleIcon } from '@heroicons/react/24/outline';
import { BrandBadge } from '../components/BrandLogo';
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

  useEffect(() => {
    document.title = 'Data Rights Request · WLM Community';
    let cancelled = false;
    apiFetch('/api/public/privacy/request', {
      suppressUnauthorized: true,
      guildId: selectedGuildId,
    })
      .then((data) => {
        if (!cancelled) {
          setSchema(data);
          if (data?.request_types?.length > 0) {
            setRequestType(data.request_types[0].value);
          }
        }
      })
      .catch((err) => {
        if (!cancelled) setLoadError(err.message || 'Could not load the request form right now.');
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedGuildId]);

  const handleSubmit = async (e) => {
    e.preventDefault();
    setSubmitError(null);
    const cleanedId = discordUserId.trim();
    if (!/^\d{17,20}$/.test(cleanedId)) {
      setSubmitError('Please enter your numeric Discord User ID (17 to 20 digits).');
      return;
    }
    if (!requestType) {
      setSubmitError('Please pick what kind of request you would like to make.');
      return;
    }

    setSubmitting(true);
    try {
      const resp = await apiFetch('/api/public/privacy/request', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: selectedGuildId,
        body: JSON.stringify({
          discord_user_id: cleanedId,
          discord_username: discordUsername.trim() || null,
          request_type: requestType,
          notes: notes.trim() || null,
        }),
      });
      setConfirmation(resp);
    } catch (err) {
      setSubmitError(err.message || 'We could not submit your request right now.');
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="min-h-screen bg-gray-900 text-gray-100 py-10 px-4 sm:px-6">
      <div className="max-w-2xl mx-auto space-y-6">
        <div className="flex flex-wrap items-center justify-between gap-3 pb-1 border-b border-gray-800">
          <Link to="/" className="inline-flex items-center gap-2.5 text-white hover:text-indigo-200 transition">
            <BrandBadge size="sm" />
            <span className="text-sm font-semibold tracking-tight">Wanna Learn More Network</span>
          </Link>
          <Link to="/" className="text-sm text-gray-400 hover:text-gray-200">
            Staff Dashboard
          </Link>
        </div>
        <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
          <Link to="/legal/privacy" className="text-indigo-300 hover:text-indigo-200">
            Read Privacy Policy
          </Link>
          <div className="flex items-center gap-4">
            <Link to={withGuildQuery('/privacy', selectedGuildId)} className="text-indigo-300 hover:text-indigo-200">
              Sign In for Instant Self-Service
            </Link>
          </div>
        </div>

        <div className="bg-gray-800 border border-gray-700 rounded-2xl p-6 sm:p-8 shadow-xl space-y-6">
          <div className="flex items-start gap-4">
            <div className="p-3 rounded-xl bg-indigo-500/15 border border-indigo-500/30 text-indigo-300 shrink-0">
              <ShieldCheckIcon className="h-7 w-7" />
            </div>
            <div>
              <h1 className="text-2xl font-bold text-white">
                {schema?.title || 'Submit a Data Rights Request'}
              </h1>
              <p className="text-sm text-gray-300 mt-1">
                {schema?.intro ||
                  'Use this form to ask for a copy of your data, request deletion, or update how we use your data — no login required.'}
              </p>
            </div>
          </div>

          {loading && (
            <div className="py-10 text-center text-gray-400 text-sm">Loading request options...</div>
          )}

          {loadError && (
            <div className="p-4 rounded-xl bg-red-900/40 border border-red-600/60 text-red-200 text-sm">
              {loadError}
            </div>
          )}

          {confirmation ? (
            <div className="rounded-xl bg-emerald-950/50 border border-emerald-600/60 p-6 space-y-4">
              <div className="flex items-start gap-3">
                <CheckCircleIcon className="h-6 w-6 text-emerald-400 shrink-0 mt-0.5" />
                <div className="space-y-1">
                  <h2 className="text-lg font-semibold text-emerald-200">Request Received</h2>
                  <p className="text-sm text-emerald-100/90 leading-relaxed">{confirmation.message}</p>
                </div>
              </div>
              <div className="flex flex-wrap gap-3 pt-2">
                <button
                  type="button"
                  onClick={() => {
                    setConfirmation(null);
                    setNotes('');
                  }}
                  className="rounded-lg bg-gray-700 hover:bg-gray-600 px-4 py-2 text-sm font-semibold text-white transition"
                >
                  Submit Another Request
                </button>
                <Link
                  to="/legal/privacy"
                  className="rounded-lg bg-indigo-600/20 hover:bg-indigo-600/30 border border-indigo-500/40 px-4 py-2 text-sm font-semibold text-indigo-200 transition"
                >
                  Read Privacy Policy
                </Link>
              </div>
            </div>
          ) : (
            schema && (
              <form onSubmit={handleSubmit} className="space-y-5">
                {submitError && (
                  <div className="p-3.5 rounded-xl bg-red-900/40 border border-red-500/60 text-red-200 text-sm">
                    {submitError}
                  </div>
                )}

                <div>
                  <label htmlFor="dsr-user-id" className="block text-sm font-medium text-gray-200 mb-1.5">
                    Your Discord User ID <span className="text-red-400">*</span>
                  </label>
                  <input
                    id="dsr-user-id"
                    type="text"
                    inputMode="numeric"
                    required
                    value={discordUserId}
                    onChange={(e) => setDiscordUserId(e.target.value)}
                    placeholder="e.g. 123456789012345678"
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3.5 py-2.5 text-sm text-white placeholder-gray-500 focus:border-indigo-500 focus:outline-none"
                  />
                  <p className="mt-1.5 text-xs text-gray-400">
                    In Discord, turn on <strong>Settings → Advanced → Developer Mode</strong>, then click your profile and choose <strong>Copy User ID</strong>.
                  </p>
                </div>

                <div>
                  <label htmlFor="dsr-username" className="block text-sm font-medium text-gray-200 mb-1.5">
                    Discord Username <span className="text-gray-400 font-normal">(optional)</span>
                  </label>
                  <input
                    id="dsr-username"
                    type="text"
                    maxLength={100}
                    value={discordUsername}
                    onChange={(e) => setDiscordUsername(e.target.value)}
                    placeholder="e.g. alex_wlm"
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3.5 py-2.5 text-sm text-white placeholder-gray-500 focus:border-indigo-500 focus:outline-none"
                  />
                </div>

                <fieldset className="space-y-2.5">
                  <legend className="text-sm font-medium text-gray-200 mb-1">
                    What would you like us to do? <span className="text-red-400">*</span>
                  </legend>
                  {(schema.request_types || []).map((opt) => {
                    const selected = requestType === opt.value;
                    return (
                      <label
                        key={opt.value}
                        className={`flex items-start gap-3 p-3.5 rounded-xl border cursor-pointer transition ${
                          selected
                            ? 'bg-indigo-600/15 border-indigo-500 text-white'
                            : 'bg-gray-900/60 border-gray-700 text-gray-200 hover:border-gray-500'
                        }`}
                      >
                        <input
                          type="radio"
                          name="request_type"
                          value={opt.value}
                          checked={selected}
                          onChange={() => setRequestType(opt.value)}
                          className="mt-1 accent-indigo-500"
                        />
                        <div className="space-y-0.5">
                          <span className="block text-sm font-semibold">{opt.label}</span>
                          <span className="block text-xs text-gray-400 leading-relaxed">
                            {opt.description}
                          </span>
                        </div>
                      </label>
                    );
                  })}
                </fieldset>

                <div>
                  <label htmlFor="dsr-notes" className="block text-sm font-medium text-gray-200 mb-1.5">
                    Additional Details <span className="text-gray-400 font-normal">(optional, up to 1,000 characters)</span>
                  </label>
                  <textarea
                    id="dsr-notes"
                    rows={4}
                    maxLength={1000}
                    value={notes}
                    onChange={(e) => setNotes(e.target.value)}
                    placeholder="Share anything that helps our team understand or verify your request (for example, what needs correcting or the best way to reach you)."
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3.5 py-2.5 text-sm text-white placeholder-gray-500 focus:border-indigo-500 focus:outline-none"
                  />
                </div>

                <div className="rounded-xl bg-gray-900/80 border border-gray-700 p-3.5 text-xs text-gray-300 flex gap-2.5">
                  <InformationCircleIcon className="h-4 w-4 text-indigo-300 shrink-0 mt-0.5" />
                  <p>
                    We respond to all requests within <strong>{schema.response_window_days || 30} days</strong>.
                    Before releasing or deleting data, an administrator will verify your identity to protect your account.
                  </p>
                </div>

                <button
                  type="submit"
                  disabled={submitting}
                  className="w-full rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-4 py-3 text-sm font-semibold text-white transition"
                >
                  {submitting ? 'Submitting Request...' : 'Submit Data Request'}
                </button>
              </form>
            )
          )}
        </div>
      </div>
    </div>
  );
}

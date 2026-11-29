import React, { useEffect, useState } from 'react';
import { apiFetch } from '../api';

function Configuration() {
  const [form, setForm] = useState({
    welcome_graduation_threshold: 50,
    welcome_wagon_report_channel_id: '',
    pronoun_regex: '\\([^()]*\\/[^()]*\\)',
    pronoun_format_hint: '',
    gsheet_spreadsheet_id: '',
    gsheet_worksheet_name: 'Channel Scores',
    mod_log_channel_id: '',
    flag_alert_channel_id: '',
    level_up_channel_id: '',
    level_up_announcements: true,
  });
  const [meta, setMeta] = useState(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(null);
  const [savedNotice, setSavedNotice] = useState(null);

  useEffect(() => {
    let active = true;
    const load = async () => {
      try {
        setLoading(true);
        const cfg = await apiFetch('/api/config');
        if (!active) return;
        setMeta(cfg);
        setForm({
          welcome_graduation_threshold: cfg.welcome_graduation_threshold ?? 50,
          welcome_wagon_report_channel_id: cfg.welcome_wagon_report_channel_id ?? '',
          pronoun_regex: cfg.pronoun_regex ?? '\\([^()]*\\/[^()]*\\)',
          pronoun_format_hint: cfg.pronoun_format_hint ?? '',
          gsheet_spreadsheet_id: cfg.gsheet_spreadsheet_id ?? '',
          gsheet_worksheet_name: cfg.gsheet_worksheet_name ?? 'Channel Scores',
          mod_log_channel_id: cfg.mod_log_channel_id ?? '',
          flag_alert_channel_id: cfg.flag_alert_channel_id ?? '',
          level_up_channel_id: cfg.level_up_channel_id ?? '',
          level_up_announcements: cfg.level_up_announcements ?? true,
        });
      } catch (e) {
        if (active) setError(e.message);
      } finally {
        if (active) setLoading(false);
      }
    };
    load();
    return () => {
      active = false;
    };
  }, []);

  const handleSubmit = async (e) => {
    e.preventDefault();
    try {
      setSaving(true);
      setError(null);
      setSavedNotice(null);
      const updated = await apiFetch('/api/config', {
        method: 'PUT',
        body: JSON.stringify({
          welcome_graduation_threshold: Number(form.welcome_graduation_threshold),
          welcome_wagon_report_channel_id: form.welcome_wagon_report_channel_id.trim() || null,
          pronoun_regex: form.pronoun_regex.trim(),
          pronoun_format_hint: form.pronoun_format_hint.trim() || null,
          gsheet_spreadsheet_id: form.gsheet_spreadsheet_id.trim() || null,
          gsheet_worksheet_name: form.gsheet_worksheet_name.trim(),
          mod_log_channel_id: form.mod_log_channel_id.trim() || null,
          flag_alert_channel_id: form.flag_alert_channel_id.trim() || null,
          level_up_channel_id: form.level_up_channel_id.trim() || null,
          level_up_announcements: Boolean(form.level_up_announcements),
        }),
      });
      setMeta(updated);
      setForm({
        welcome_graduation_threshold: updated.welcome_graduation_threshold ?? 50,
        welcome_wagon_report_channel_id: updated.welcome_wagon_report_channel_id ?? '',
        pronoun_regex: updated.pronoun_regex ?? '\\([^()]*\\/[^()]*\\)',
        pronoun_format_hint: updated.pronoun_format_hint ?? '',
        gsheet_spreadsheet_id: updated.gsheet_spreadsheet_id ?? '',
        gsheet_worksheet_name: updated.gsheet_worksheet_name ?? 'Channel Scores',
        mod_log_channel_id: updated.mod_log_channel_id ?? '',
        flag_alert_channel_id: updated.flag_alert_channel_id ?? '',
        level_up_channel_id: updated.level_up_channel_id ?? '',
        level_up_announcements: updated.level_up_announcements ?? true,
      });
      setSavedNotice('Settings saved to database and applied immediately.');
    } catch (e) {
      setError(e.message);
    } finally {
      setSaving(false);
    }
  };

  if (loading) {
    return (
      <main className="flex-1 p-8">
        <p className="text-gray-300">Loading configuration...</p>
      </main>
    );
  }

  if (!meta) {
    return (
      <main className="flex-1 p-8 space-y-4">
        <h1 className="text-3xl font-bold text-white">Configuration</h1>
        <p className="text-red-400">Could not load configuration: {error || 'Unknown error'}</p>
        <button
          onClick={() => window.location.reload()}
          className="bg-indigo-600 hover:bg-indigo-500 text-white text-sm font-semibold px-4 py-2 rounded"
        >
          Retry
        </button>
      </main>
    );
  }

  return (
    <main className="flex-1 p-6 md:p-8 space-y-6 max-w-4xl">
      <h1 className="text-3xl font-bold text-white">Configuration</h1>

      {savedNotice && (
        <div className="bg-green-900/50 border border-green-600 text-green-200 px-4 py-3 rounded text-sm">
          {savedNotice}
        </div>
      )}
      {error && (
        <div className="bg-red-900/50 border border-red-600 text-red-200 px-4 py-3 rounded text-sm">
          Error: {error}
        </div>
      )}

      <form
        onSubmit={handleSubmit}
        className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg space-y-5"
      >
        <h2 className="text-lg font-semibold text-white">Runtime Guild Settings</h2>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Welcome Wagon Graduation Threshold (messages)
            </label>
            <input
              type="number"
              min="1"
              required
              value={form.welcome_graduation_threshold}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, welcome_graduation_threshold: e.target.value }))
              }
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white"
            />
          </div>

          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Welcome Wagon Report Channel ID (optional)
            </label>
            <input
              type="text"
              value={form.welcome_wagon_report_channel_id}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, welcome_wagon_report_channel_id: e.target.value }))
              }
              placeholder="Discord channel snowflake ID"
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white font-mono"
            />
          </div>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Moderation Log Channel ID (optional)
            </label>
            <input
              type="text"
              value={form.mod_log_channel_id}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, mod_log_channel_id: e.target.value }))
              }
              placeholder="Channel for /warn, /flag, /timeout, /kick, /ban logs"
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white font-mono"
            />
          </div>

          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Level-Up Announcement Channel ID (optional)
            </label>
            <input
              type="text"
              value={form.level_up_channel_id}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, level_up_channel_id: e.target.value }))
              }
              placeholder="Blank = announce in the active channel"
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white font-mono"
            />
          </div>
        </div>

        <label className="inline-flex items-center gap-2.5 text-sm text-gray-200 cursor-pointer">
          <input
            type="checkbox"
            checked={form.level_up_announcements}
            onChange={(e) =>
              setForm((prev) => ({ ...prev, level_up_announcements: e.target.checked }))
            }
            className="rounded border-gray-600 bg-gray-900 text-indigo-500"
          />
          Enable XP level-up announcements in Discord
        </label>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Red Flag Alert Channel ID (optional)
            </label>
            <input
              type="text"
              value={form.flag_alert_channel_id}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, flag_alert_channel_id: e.target.value }))
              }
              placeholder="Dedicated channel for urgent /red role-ping alerts"
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white font-mono"
            />
          </div>

          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Pronoun Format Hint (optional)
            </label>
            <input
              type="text"
              value={form.pronoun_format_hint}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, pronoun_format_hint: e.target.value }))
              }
              placeholder="e.g. Name (they/them)"
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white"
            />
          </div>
        </div>

        <div>
          <label className="block text-sm text-gray-300 mb-1">Pronoun Validation Regex</label>
          <input
            type="text"
            required
            value={form.pronoun_regex}
            onChange={(e) => setForm((prev) => ({ ...prev, pronoun_regex: e.target.value }))}
            className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white font-mono"
          />
        </div>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Google Sheets Spreadsheet ID (optional)
            </label>
            <input
              type="text"
              value={form.gsheet_spreadsheet_id}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, gsheet_spreadsheet_id: e.target.value }))
              }
              placeholder="From docs.google.com/spreadsheets/d/<ID>/edit"
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white font-mono"
            />
          </div>

          <div>
            <label className="block text-sm text-gray-300 mb-1">
              Google Sheets Worksheet Name
            </label>
            <input
              type="text"
              required
              value={form.gsheet_worksheet_name}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, gsheet_worksheet_name: e.target.value }))
              }
              className="w-full bg-gray-900 border border-gray-700 rounded px-3 py-2 text-white"
            />
          </div>
        </div>

        <button
          type="submit"
          disabled={saving}
          className="bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white font-semibold px-5 py-2 rounded"
        >
          {saving ? 'Saving...' : 'Save Settings'}
        </button>
      </form>

      {meta && (
        <section className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg space-y-3">
          <h2 className="text-lg font-semibold text-white">Environment-Managed IDs (Read-Only)</h2>
          <p className="text-xs text-gray-400">
            Secrets and core Discord role/guild bindings are managed in <code>.env</code> and never exposed to the browser.
          </p>
          <dl className="grid grid-cols-1 md:grid-cols-2 gap-3 text-sm pt-2">
            <div>
              <dt className="text-gray-400">Guild ID</dt>
              <dd className="font-mono">{meta.guild_id || 'Not set'}</dd>
            </div>
            <div>
              <dt className="text-gray-400">Waiting Room Channel</dt>
              <dd className="font-mono">{meta.approval_waiting_room_channel_id || 'Not set'}</dd>
            </div>
            <div>
              <dt className="text-gray-400">Unapproved Role</dt>
              <dd className="font-mono">{meta.approval_unapproved_role_id || 'Not set'}</dd>
            </div>
            <div>
              <dt className="text-gray-400">Member Role</dt>
              <dd className="font-mono">{meta.approval_member_role_id || 'Not set'}</dd>
            </div>
            <div>
              <dt className="text-gray-400">Welcome Wagon Role</dt>
              <dd className="font-mono">{meta.welcome_wagon_role_id || 'Not set'}</dd>
            </div>
            <div>
              <dt className="text-gray-400">New In Town Role</dt>
              <dd className="font-mono">{meta.welcome_new_in_town_role_id || 'Not set'}</dd>
            </div>
            <div>
              <dt className="text-gray-400">Discord OAuth2</dt>
              <dd>{meta.oauth_configured ? '✅ Configured' : '⚠️ Not configured'}</dd>
            </div>
            <div>
              <dt className="text-gray-400">GCP Service Account Key</dt>
              <dd>{meta.sheets_key_present ? '✅ Present' : '— Not present'}</dd>
            </div>
          </dl>
        </section>
      )}
    </main>
  );
}

export default Configuration;

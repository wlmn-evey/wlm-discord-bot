import React, { useEffect, useState } from 'react';
import ConfirmDialog from '../ConfirmDialog';
import ChannelPicker from '../setup/ChannelPicker';

export function GraduateConfirmModal({
  open,
  members,
  threshold,
  busy,
  onConfirm,
  onCancel,
}) {
  const [announce, setAnnounce] = useState(false);
  const [channelId, setChannelId] = useState('');

  const memberKey = (members || []).map((m) => m.id).join(',');
  useEffect(() => {
    setAnnounce(false);
    setChannelId('');
  }, [open, memberKey]);

  if (!open || !members?.length) return null;

  const isBatch = members.length > 1;
  const underCount = members.filter((m) => (m.message_count || 0) < threshold).length;

  const title = isBatch
    ? `Graduate ${members.length} members from New In Town?`
    : `Graduate ${members[0].display_name}?`;

  const description = isBatch
    ? `This removes the New In Town role from ${members.length} selected members right away.`
    : `${members[0].display_name} currently has ${members[0].message_count} of ${threshold} messages. Graduating removes their New In Town role right away.`;

  return (
    <ConfirmDialog
      open={open}
      variant={underCount > 0 ? 'warning' : 'success'}
      title={title}
      description={description}
      confirmLabel={isBatch ? `Graduate ${members.length} Members` : 'Graduate Member'}
      busy={busy}
      onConfirm={() => onConfirm({ announce, channelId: channelId || null })}
      onCancel={onCancel}
    >
      <div className="space-y-3">
        {underCount > 0 && (
          <div className="rounded-lg bg-amber-950/60 border border-amber-600/60 p-3 text-xs text-amber-100">
            {isBatch
              ? `${underCount} of these members are still under the ${threshold}-message goal. Make sure you meant to graduate them early.`
              : `Heads up: ${members[0].display_name} is still below the ${threshold}-message goal.`}
          </div>
        )}

        <label className="flex items-start gap-2.5 rounded-lg bg-gray-900 border border-gray-700 p-3 text-xs text-gray-200 cursor-pointer">
          <input
            type="checkbox"
            checked={announce}
            onChange={(e) => setAnnounce(e.target.checked)}
            className="mt-0.5 rounded border-gray-600 bg-gray-800 accent-indigo-500"
          />
          <span>
            <strong className="text-white block">Post a celebration card in Discord</strong>
            <span className="text-gray-400">
              {isBatch
                ? 'Sends one grouped congratulation card mentioning all newly graduated members.'
                : 'Posts a warm congratulation card welcoming them as a full member.'}
            </span>
          </span>
        </label>

        {announce && (
          <ChannelPicker
            id="ww-celebrate-channel"
            label="Celebration Channel"
            value={channelId}
            onChange={setChannelId}
            emptyLabel="Use default celebration channel"
          />
        )}
      </div>
    </ConfirmDialog>
  );
}

export function QuickApproveModal({ open, member, busy, onConfirm, onCancel }) {
  const [pronouns, setPronouns] = useState('');
  const [preferredName, setPreferredName] = useState('');

  useEffect(() => {
    setPronouns('');
    setPreferredName('');
  }, [open, member?.id]);

  if (!open || !member) return null;

  return (
    <ConfirmDialog
      open={open}
      variant="success"
      title={`Approve ${member.display_name}?`}
      description="This grants the Member role, removes Unapproved, enrolls new arrivals in New In Town, and sends a friendly Welcome DM."
      confirmLabel="Approve Member"
      busy={busy}
      onConfirm={() =>
        onConfirm({
          pronouns: pronouns.trim() || undefined,
          preferred_name: preferredName.trim() || undefined,
        })
      }
      onCancel={onCancel}
    >
      <div className="space-y-3">
        <div>
          <label htmlFor="approve-pronouns" className="block text-xs font-medium text-gray-300 mb-1">
            Pronouns (optional, recommended if missing from nickname)
          </label>
          <input
            id="approve-pronouns"
            type="text"
            maxLength={28}
            value={pronouns}
            onChange={(e) => setPronouns(e.target.value)}
            placeholder="e.g. she/her, they/them, any, none, or she/her, they/them"
            className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
          />
        </div>
        <div>
          <label htmlFor="approve-pref" className="block text-xs font-medium text-gray-300 mb-1">
            Shorter Preferred Name (optional)
          </label>
          <input
            id="approve-pref"
            type="text"
            maxLength={24}
            value={preferredName}
            onChange={(e) => setPreferredName(e.target.value)}
            placeholder="Leave blank to keep their current name"
            className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
          />
        </div>
      </div>
    </ConfirmDialog>
  );
}

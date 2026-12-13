import React, { useEffect, useState } from 'react';
import ConfirmDialog from '../ConfirmDialog';
import { ChannelPicker } from '../pickers';

export function GraduateConfirmModal({
  labels,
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
    ? `Graduate ${members.length} members from ${labels.newcomerRole}?`
    : `Graduate ${members[0].display_name}?`;

  const description = isBatch
    ? `This removes ${labels.newcomerRole} from ${members.length} selected members.`
    : `${members[0].display_name} currently has ${members[0].message_count} of ${threshold} messages. Graduating removes ${labels.newcomerRole}.`;

  return (
    <ConfirmDialog
      open={open}
      variant={underCount > 0 ? 'warning' : 'success'}
      title={title}
      description={description}
      confirmDisabled={members.length > 50}
      confirmLabel={isBatch ? `Graduate ${members.length} Members` : 'Graduate Member'}
      busy={busy}
      onConfirm={() => onConfirm({ announce, channelId: channelId || null })}
      onCancel={onCancel}
    >
      <div className="space-y-3">
        {members.length > 50 && (
          <p role="alert" className="text-sm text-clay-ink">
            Select up to 50 members for each graduation.
          </p>
        )}
        {underCount > 0 && (
          <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3 text-xs text-ochre-ink">
            {isBatch
              ? `${underCount} of these members are still under the ${threshold}-message goal. Make sure you meant to graduate them early.`
              : `Heads up: ${members[0].display_name} is still below the ${threshold}-message goal.`}
          </div>
        )}

        <label className="flex items-start gap-2.5 rounded-xl bg-inset border border-line p-3 text-xs text-ink-secondary cursor-pointer hover:bg-hover/60 transition-colors">
          <input
            type="checkbox"
            checked={announce}
            onChange={(e) => setAnnounce(e.target.checked)}
            className="mt-0.5 rounded border-line-strong bg-card accent-accent"
          />
          <span>
            <strong className="text-ink font-semibold block">Post a celebration card in Discord</strong>
            <span className="text-ink-muted">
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
            kind="text"
            preset="welcome_celebration"
            emptyLabel="Use default celebration channel"
          />
        )}
      </div>
    </ConfirmDialog>
  );
}

export function QuickApproveModal({ labels, open, member, busy, onConfirm, onCancel }) {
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
      description={`Approval grants ${labels.memberRole} and removes ${labels.waitingRoomRole}. New arrivals may also receive ${labels.newcomerRole} and a welcome message.`}
      confirmLabel="Approve Member"
      busy={busy}
      onConfirm={() =>
        onConfirm({
          pronouns: pronouns.trim() || undefined,
          preferred_name: pronouns.trim() ? preferredName.trim() || undefined : undefined,
        })
      }
      onCancel={onCancel}
    >
      <div className="space-y-3">
        <div>
          <label htmlFor="approve-pronouns" className="block text-xs font-medium text-ink-secondary mb-1">
            Pronouns (optional, recommended if missing from nickname)
          </label>
          <input
            id="approve-pronouns"
            type="text"
            maxLength={28}
            value={pronouns}
            onChange={(e) => setPronouns(e.target.value)}
            placeholder="e.g. she/her, they/them, any or none"
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </div>
        <div>
          <label htmlFor="approve-pref" className="block text-xs font-medium text-ink-secondary mb-1">
            Preferred name (optional when adding pronouns)
          </label>
          <input
            id="approve-pref"
            disabled={!pronouns.trim()}
            type="text"
            maxLength={24}
            value={preferredName}
            onChange={(e) => setPreferredName(e.target.value)}
            placeholder={pronouns.trim() ? 'Leave blank to keep their current name' : 'Add pronouns to update the nickname'}
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </div>
      </div>
    </ConfirmDialog>
  );
}

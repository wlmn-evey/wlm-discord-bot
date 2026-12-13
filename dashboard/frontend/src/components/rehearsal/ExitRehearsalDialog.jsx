import React from 'react';
import ConfirmDialog from '../ConfirmDialog';
import { formatNumber } from '../../utils/format';

export default function ExitRehearsalDialog({
  open,
  guildName,
  isSandbox,
  stagedCount,
  busy,
  onConfirm,
  onCancel,
}) {
  return (
    <ConfirmDialog
      open={open}
      title="Turn off Rehearsal Mode?"
      description={
        isSandbox
          ? 'This changes the sandbox only. No live Discord server will be affected.'
          : 'The bot can immediately resume automated actions in ' + (guildName || 'this server') +
            ', including messages and role changes, using the last saved settings.'
      }
      variant="warning"
      busy={busy}
      confirmLabel={isSandbox ? 'Turn Off in Sandbox' : 'Resume Live Actions'}
      cancelLabel="Keep Rehearsing"
      onCancel={onCancel}
      onConfirm={onConfirm}
    >
      <p className="text-sm text-ink-secondary leading-relaxed">
        {stagedCount > 0
          ? formatNumber(stagedCount) + ' staged ' + (stagedCount === 1 ? 'item will' : 'items will') +
            ' stay pending. '
          : ''}
        This skips the Go Live checklist and leaves the staged plan untouched. To review and
        apply the plan, keep rehearsing and open Go Live in Rehearsal Studio.
      </p>
    </ConfirmDialog>
  );
}

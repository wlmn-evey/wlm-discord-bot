const NEUTRAL = 'bg-inset text-ink-secondary border-line';
const STANDS = 'bg-clay-bg text-clay-ink border-clay-border';

// How an appeal stands, in the words that members and the team also read in Discord (`AppealResult`
// in src/db/moderation_cases.rs). The server says which one it is.
const RESULTS = {
  waiting: { label: 'Waiting for a decision', tone: 'bg-ochre-bg text-ochre-ink border-ochre-border' },
  turned_down: { label: 'Turned down', tone: STANDS },
  ran_out: { label: 'Not decided in time', tone: STANDS },
  partly_accepted: { label: 'Partly accepted', tone: 'bg-sky-bg text-sky-ink border-sky-border' },
  accepted: { label: 'Accepted', tone: 'bg-sage-bg text-sage-ink border-sage-border' },
  withdrawn: { label: 'Withdrawn', tone: NEUTRAL },
};

export function appealResult(result) {
  return RESULTS[result] ?? { label: 'Unknown', tone: NEUTRAL };
}

const PENALTIES = {
  warn_yellow: 'warning',
  warn_red: 'warning',
  timeout: 'timeout',
  kick: 'kick',
  softban: 'kick',
  ban: 'ban',
  tempban: 'ban',
};

/** What a penalty is called in the middle of a sentence. */
export function penaltyName(action) {
  return PENALTIES[action] ?? 'penalty';
}

/** Whether there is something to lift on Discord. A warning or a kick leaves nothing there. */
export function lastsOnDiscord(action) {
  return ['timeout', 'ban'].includes(penaltyName(action));
}

/**
 * Tells whoever decided about a penalty what they did, and what became of it on Discord. `answer`
 * is what the server said.
 */
export function announceDecision(toast, done, answer) {
  const unsolved = ['not_lifted', 'unknown'].includes(answer.penalty_now);
  const announce = unsolved ? toast.warning : toast.success;
  announce([done, answer.reversal_status].filter(Boolean).join(' '));
}

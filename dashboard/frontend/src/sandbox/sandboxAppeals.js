import { penaltyName } from '../utils/appeals';
import { SANDBOX_GUILD_ID, SANDBOX_USER } from './constants';
import { SandboxHttpError } from './runtime';

const HOUR_MS = 3_600_000;
const ME = { id: SANDBOX_USER.user_id, name: SANDBOX_USER.display_name };
const TAYLOR = { id: '999999999999990104', name: 'Taylor (Mod)' };
const CASEY = { id: '999999999999990105', name: 'Casey' };
const DEVON = { id: '999999999999990107', name: 'Devon' };
// Was kicked, so the member list doesn't have them.
const ROBIN = { id: '999999999999990199', name: 'Robin (they/them)' };

const RESULTS = {
  pending: 'waiting',
  overturned: 'accepted',
  reduced: 'partly_accepted',
  upheld: 'turned_down',
};
const LABELS = { overturned: 'Accepted', reduced: 'Partly accepted', upheld: 'Turned down' };

function sampleRecords() {
  const ago = (hours) => new Date(Date.now() - hours * HOUR_MS).toISOString();
  const givenCase = (id, action, member, moderator, hours, reason, minutes = null) => ({
    id, guild_id: SANDBOX_GUILD_ID, action, reason, track: 'conduct', severity_weight: 1,
    target_user_id: member.id, target_user_name: member.name, channel_id: null, channel_name: null,
    moderator_id: moderator.id, moderator_name: moderator.name, duration_minutes: minutes,
    voided_at: null, voided_by: null, voided_by_name: null, void_reason: null, created_at: ago(hours),
  });
  const appeal = (id, caseId, hours, reason, more) => ({
    id, case_id: caseId, reason, status: 'pending', reviewer_id: null, reviewer_name: null,
    reviewer_reason: null, resolved_at: null, created_at: ago(hours), timeout_at: ago(hours - 72), ...more,
  });
  return {
    cases: [
      givenCase(41, 'timeout', CASEY, TAYLOR, 26, '2 hours: Kept posting links after a reminder', 120),
      givenCase(38, 'kick', ROBIN, ME, 20, 'Advertised another server in private messages'),
      givenCase(29, 'warn_yellow', DEVON, TAYLOR, 200, 'Off-topic posts in the help channel'),
    ],
    appeals: [
      appeal(3, 41, 24, 'The links were to the event page. Another moderator had asked me to share it.'),
      appeal(2, 38, 10, 'I only told one friend about it, and I won’t do it again.'),
      // Nobody decided in time.
      appeal(1, 29, 190, 'I thought that was the right channel.', {
        status: 'upheld', result: 'ran_out', reviewer_id: '0', reviewer_name: 'Automatic', resolved_at: ago(118),
      }),
    ],
    comments: [],
  };
}

function records(state) {
  state.moderation ??= sampleRecords();
  return state.moderation;
}

/** An appeal as the team sees it, with why this person can't decide about it. */
function shown(state, appeal) {
  const about = records(state).cases.find((row) => row.id === appeal.case_id);
  const why = about.moderator_id === ME.id ? 'You gave this penalty, so someone else has to decide.' : null;
  return {
    result: RESULTS[appeal.status],
    ...appeal,
    action: about.action,
    case_reason: about.reason,
    appellant_id: about.target_user_id,
    appellant_name: about.target_user_name,
    original_moderator_id: about.moderator_id,
    original_moderator_name: about.moderator_name,
    updated_at: appeal.resolved_at ?? appeal.created_at,
    cannot: appeal.status === 'pending' ? { turn_down: why, accept: why, lift: why } : null,
  };
}

/** The appeals that wait for a decision. The one that runs out first comes first. */
export function sandboxWaitingAppeals(state) {
  return records(state).appeals
    .filter((appeal) => appeal.status === 'pending')
    .sort((a, b) => a.timeout_at.localeCompare(b.timeout_at))
    .map((appeal) => shown(state, appeal));
}

function reasonFrom(body) {
  const reason = String(body?.reason ?? '').trim();
  if (!reason) throw new SandboxHttpError('Please include a reason.', { status: 400 });
  return reason;
}

function close(state, appeal, status, reason) {
  const now = new Date().toISOString();
  Object.assign(appeal, {
    status, reviewer_id: ME.id, reviewer_name: ME.name, reviewer_reason: reason, resolved_at: now,
  });
  comment(state, appeal.case_id, `Appeal #${appeal.id}: ${LABELS[status]}. ${reason}`);
}

function comment(state, caseId, content) {
  const { comments } = records(state);
  const row = {
    id: comments.length + 1, case_id: caseId, author_id: ME.id, author_name: ME.name, content,
    created_at: new Date().toISOString(),
  };
  comments.push(row);
  return row;
}

/** Takes a penalty back. The only sample that lasts on Discord ended long ago. */
function takeBack(row, reason) {
  Object.assign(row, {
    voided_at: new Date().toISOString(), voided_by: ME.id, voided_by_name: ME.name, void_reason: reason,
  });
  return row.action === 'timeout'
    ? { penalty_now: 'had_ended', reversal_status: `The ${penaltyName(row.action)} had already ended.` }
    : { penalty_now: 'not_on_discord', reversal_status: null };
}

function decide(state, appeal, body) {
  const { cannot, result } = shown(state, appeal);
  if (appeal.status !== 'pending') {
    const label = result === 'ran_out' ? 'Not decided in time' : LABELS[appeal.status];
    throw new SandboxHttpError(`Appeal #${appeal.id} is already closed: ${label}.`, { status: 409 });
  }
  if (cannot.turn_down) throw new SandboxHttpError(cannot.turn_down, { status: 403 });
  if (!LABELS[body?.status]) throw new SandboxHttpError('Please choose a decision.', { status: 400 });
  const reason = reasonFrom(body);
  close(state, appeal, body.status, reason);
  const about = records(state).cases.find((row) => row.id === appeal.case_id);
  const penalty = body.status === 'overturned'
    ? takeBack(about, `Appeal #${appeal.id} was accepted: ${reason}`)
    : { penalty_now: null, reversal_status: null };
  return { appeal: shown(state, appeal), ...penalty, dm_sent: body.dm_user !== false };
}

/** Appeals, the cases behind them, and the history that lists those cases. */
export function handleAppealsRoute(state, { pathname, searchParams, method, body }) {
  const { cases, appeals, comments } = records(state);
  const found = (rows, id, what) => {
    const row = rows.find((candidate) => String(candidate.id) === id);
    if (!row) throw new SandboxHttpError(`${what} #${id} wasn’t found.`, { status: 404 });
    return row;
  };

  if (method === 'GET' && pathname === '/api/moderation/logs') {
    const action = searchParams.get('action');
    const words = (searchParams.get('q') ?? '').trim().toLowerCase();
    const logs = cases.filter(
      (row) => (!action || row.action === action) && row.reason.toLowerCase().includes(words)
    );
    return {
      handled: true,
      data: { logs, total: logs.length, available_actions: [...new Set(cases.map((row) => row.action))] },
    };
  }

  if (method === 'GET' && pathname === '/api/moderation/appeals') {
    const status = searchParams.get('status');
    const closed = appeals.filter((appeal) => appeal.status !== 'pending');
    const all = [...sandboxWaitingAppeals(state), ...closed.map((appeal) => shown(state, appeal))];
    const matching = all.filter((appeal) => !status || appeal.status === status);
    const offset = Number(searchParams.get('offset') || 0);
    const limit = Number(searchParams.get('limit') || 25);
    return {
      handled: true,
      data: { appeals: matching.slice(offset, offset + limit), total: matching.length, limit, offset },
    };
  }

  const [, appealId] = pathname.match(/^\/api\/moderation\/appeals\/(\d+)\/resolve$/) ?? [];
  if (appealId && method === 'POST') {
    const data = decide(state, found(appeals, appealId, 'Appeal'), body);
    return { handled: true, mutated: true, data };
  }

  const [, caseId, step] = pathname.match(/^\/api\/moderation\/cases\/(\d+)(?:\/(comments|void))?$/) ?? [];
  if (!caseId) return { handled: false };
  const about = found(cases, caseId, 'Case');
  const appeal = appeals.find((row) => row.case_id === about.id);
  if (!step && method === 'GET') {
    return {
      handled: true,
      data: {
        case: about,
        comments: comments.filter((row) => row.case_id === about.id),
        appeal: appeal ? shown(state, appeal) : null,
      },
    };
  }
  if (step === 'comments' && method === 'POST') {
    const data = comment(state, about.id, String(body?.content ?? '').trim());
    return { handled: true, mutated: true, data };
  }
  if (step === 'void' && method === 'POST') {
    if (about.voided_at) {
      throw new SandboxHttpError(`Case #${about.id} has already been voided.`, { status: 409 });
    }
    const reason = reasonFrom(body);
    const penalty = takeBack(about, reason);
    if (appeal?.status === 'pending') {
      close(state, appeal, 'overturned', `The moderators took this penalty back: ${reason}`);
    }
    return { handled: true, mutated: true, data: { case: about, ...penalty } };
  }
  return { handled: false };
}

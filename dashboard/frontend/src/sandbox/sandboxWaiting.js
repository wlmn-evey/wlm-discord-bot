import { SANDBOX_GUILD_ID, SANDBOX_USER } from './constants';

// The kinds of work and their order, as in `src/waiting/mod.rs`. The practice server has no sample
// records for most of them.
const KINDS = [
  'flag', 'ask_mod', 'appeal', 'welcome_help', 'announcement', 'privacy_request', 'waiting_room',
  'newcomer', 'question', 'answer', 'suggestion', 'automod_suggestion', 'graduation', 'lock',
];

function person(id, nickname) {
  if (!id) return null;
  const [, name, pronouns] = /^(.+?)(?:\s*\(([^()]*\/[^()]*)\))?$/.exec(nickname ?? '') ?? [];
  return { id: String(id), name: name ?? null, pronouns: pronouns ?? null, avatar_url: null };
}

function item(kind, id, since, more) {
  return {
    kind, id: String(id), since: since ?? null, due: null, now: true, held_by: null, who_can: 'you', ...more,
  };
}

/** Someone else is already on it, so it can wait for everyone but them. */
function takenBy(id, name) {
  return { held_by: person(id, name), now: !id || id === SANDBOX_USER.user_id };
}

const forYou = (row) => row.who_can === 'you';
const nowForYouFirst = (a, b) => Number(forYou(b)) - Number(forYou(a)) || Number(b.now) - Number(a.now);
const mostUrgentFirst = (a, b) =>
  nowForYouFirst(a, b) || String(a.due ?? a.since).localeCompare(String(b.due ?? b.since));
const earliest = (times) => times.filter(Boolean).sort()[0] ?? null;

/**
 * What waits for someone in the practice server. It is made from the same sample records as the
 * pages behind it, so that nobody is sent to work that isn't there.
 */
export function sandboxWaitingList({
  waitingRoom, welcomeQueue, readyToGraduate, inquiries, appeals,
}) {
  const found = {
    ask_mod: inquiries
      .filter((row) => ['open', 'claimed'].includes(row.status))
      .map((row) => item('ask_mod', row.id, row.created_at, {
        person: person(row.author_id, row.author_name),
        ...takenBy(row.claimed_by, row.claimed_by_name),
      })),
    appeal: appeals.map((row) => item('appeal', row.id, row.created_at, {
      person: person(row.appellant_id, row.appellant_name),
      action: row.action,
      case_id: row.case_id,
      due: row.timeout_at,
      who_can: row.cannot.accept ? 'another_moderator' : 'you',
    })),
    welcome_help: welcomeQueue
      .filter((row) => row.status === 'escalated')
      .map((row) => item('welcome_help', row.user_id, row.escalated_at, {
        person: person(row.user_id, row.display_name),
        asked_by: person(row.escalated_by, row.escalated_by_name),
      })),
    waiting_room: waitingRoom.map((member) => item('waiting_room', member.user_id, member.joined_at, {
      person: person(member.user_id, member.display_name),
    })),
    newcomer: welcomeQueue
      .filter((row) => ['pending', 'claimed'].includes(row.status))
      .map((row) => item('newcomer', row.user_id, row.approved_at, {
        person: person(row.user_id, row.display_name),
        messages: row.message_count,
        ...takenBy(row.claimed_by, row.claimed_by_name),
      })),
    graduation: readyToGraduate.map((member) => item('graduation', member.id, member.joined_at, {
      person: person(member.id, member.display_name),
      messages: member.message_count,
      now: false,
    })),
  };
  const lists = KINDS.map((kind) => (found[kind] ?? []).sort(mostUrgentFirst));
  return {
    guild_id: SANDBOX_GUILD_ID,
    checked_at: new Date().toISOString(),
    kinds: lists.map((items, index) => ({
      kind: KINDS[index],
      total: items.length,
      now: items.filter((row) => row.now).length,
      oldest: earliest(items.map((row) => row.since)),
      next_due: earliest(items.map((row) => row.due)),
      who_can: items[0]?.who_can ?? 'you',
    })),
    items: lists.flat().sort(nowForYouFirst),
    incomplete: [],
  };
}

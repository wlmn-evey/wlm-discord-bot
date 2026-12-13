import { isPortalGuildId } from '../api';

// An omitted server can resolve to the member's default. A malformed one
// must be fixed explicitly before showing any account controls.
export function validateMemberServer(guildId) {
  if (guildId !== null && !isPortalGuildId(guildId)) {
    throw new Error('This link does not identify a single Discord server. Choose a server in My Hub.');
  }
}

export function memberServerForRequest(guildId, member) {
  if (guildId !== null && member?.guild_id !== guildId) {
    throw new Error('Your session did not match the selected server. Try again to check your selection.');
  }
  const requested = guildId ?? member?.guild_id;
  if (!isPortalGuildId(requested)) {
    throw new Error('Choose a server to load your account details.');
  }
  return requested;
}

export function checkMemberResponse(response, requested, member) {
  if (
    response?.guild_id !== requested ||
    (response.user_id && member?.user_id && response.user_id !== member.user_id)
  ) {
    throw new Error('Your account or server changed while loading. Try again to check your selection.');
  }
}

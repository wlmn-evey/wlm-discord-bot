import { createContext, useContext } from 'react';

export const GuildContext = createContext(null);

export function useGuilds() {
  const ctx = useContext(GuildContext);
  if (!ctx) {
    throw new Error('useGuilds must be used within a GuildProvider');
  }
  return ctx;
}

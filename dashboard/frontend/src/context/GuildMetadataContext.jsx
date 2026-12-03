import { createContext, useContext } from 'react';

export const GuildMetadataContext = createContext(null);

export function useGuildMetadata() {
  const ctx = useContext(GuildMetadataContext);
  if (!ctx) throw new Error('useGuildMetadata must be used within a GuildMetadataProvider');
  return ctx;
}

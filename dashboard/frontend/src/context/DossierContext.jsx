import { createContext, useContext } from 'react';

export const DossierContext = createContext(null);

export function useDossier() {
  const ctx = useContext(DossierContext);
  if (!ctx) throw new Error('useDossier must be used within a DossierProvider');
  return ctx;
}

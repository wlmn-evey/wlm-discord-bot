import React, { useCallback, useMemo, useState } from 'react';
import { DossierContext } from './DossierContext';

export function DossierProvider({ children }) {
  const [target, setTarget] = useState(null);
  const [refreshTick, setRefreshTick] = useState(0);

  const openDossier = useCallback((userId, fallbackName = null) => {
    if (!userId) return;
    setTarget({ userId: String(userId), fallbackName });
  }, []);

  const closeDossier = useCallback(() => {
    setTarget(null);
  }, []);

  const notifyMutation = useCallback(() => {
    setRefreshTick((t) => t + 1);
  }, []);

  const value = useMemo(
    () => ({
      target,
      refreshTick,
      openDossier,
      closeDossier,
      notifyMutation,
    }),
    [target, refreshTick, openDossier, closeDossier, notifyMutation]
  );

  return <DossierContext.Provider value={value}>{children}</DossierContext.Provider>;
}

import React from 'react';

function Header({ status, user, onLogout }) {
  const isOnline = Boolean(status?.logged_in);

  return (
    <header className="bg-gray-800 border-b border-gray-700 text-white px-6 py-3 shadow-md flex items-center justify-between">
      <div className="flex items-center gap-3">
        <h1 className="text-xl font-semibold">WLM Bot Dashboard</h1>
        <span
          className={`inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-medium ${
            isOnline
              ? 'bg-green-900/60 text-green-300 border border-green-700'
              : 'bg-red-900/60 text-red-300 border border-red-700'
          }`}
        >
          <span
            className={`h-2 w-2 rounded-full ${isOnline ? 'bg-green-400' : 'bg-red-400'}`}
          />
          {isOnline ? status?.bot_tag || 'Online' : 'Offline'}
        </span>
      </div>

      {user && (
        <div className="flex items-center gap-3">
          {user.avatar_url && (
            <img
              src={user.avatar_url}
              alt={user.display_name}
              className="h-8 w-8 rounded-full border border-gray-600"
            />
          )}
          <span className="text-sm text-gray-200 font-medium">{user.display_name}</span>
          {status?.auth_required && (
            <button
              onClick={onLogout}
              className="text-xs bg-gray-700 hover:bg-gray-600 text-gray-200 px-3 py-1.5 rounded transition"
            >
              Sign Out
            </button>
          )}
        </div>
      )}
    </header>
  );
}

export default Header;

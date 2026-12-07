// The saved session whose replay is open in the player now, wherever it was opened from (the Replays page, a sidebar
// entry), so that the sidebar marks that session while it shows: null with none open, or one of a session not saved.

export const replaying = $state<{ profile: string | null }>({ profile: null });

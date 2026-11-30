// The section the admin page opens at the next time it opens (the health banner's Details opens Disks)
let next: string | null = null;

export function openAdminAt(section: string) {
  next = section;
}

export function takeAdminSection(): string | null {
  const s = next;
  next = null;
  return s;
}

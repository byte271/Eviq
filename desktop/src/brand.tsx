export function Mark() {
  return <svg class="mark" viewBox="0 0 32 32" fill="none" aria-hidden="true">
    <path d="M19.5 7h-9a3 3 0 0 0-3 3v12a3 3 0 0 0 3 3h9M13.5 16h5.2" stroke="currentColor" stroke-width="4.2" stroke-linecap="round" stroke-linejoin="round" />
    <circle class="mark-dot" cx="24.6" cy="16" r="2.75" />
  </svg>;
}

export function Logo(props: { small?: boolean }) {
  return <span classList={{ brand: true, small: props.small }}><Mark /><span>Eviq</span></span>;
}

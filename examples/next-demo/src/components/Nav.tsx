const links = [
  { href: '/', label: 'Home' },
  { href: '/about', label: 'About' },
];

export const Nav = () => (
  <nav>
    {links.map((l) => (
      <a key={l.href} href={l.href}>{l.label}</a>
    ))}
  </nav>
);

import { Nav } from '@/components/Nav';

export const metadata = {
  title: 'Next demo',
  description: 'Try Phorge on a Next.js app',
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      <body>
        <Nav />
        {children}
      </body>
    </html>
  );
}

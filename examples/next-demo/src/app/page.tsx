import { PostCard } from '@/components/PostCard';
import { getPosts } from '@/lib/posts';

// Framework panel (Alt+6): Pages & API, Components, npm scripts.
export default async function Home() {
  const posts = await getPosts();
  return (
    <main className="home">
      <h1>Latest posts</h1>
      {posts.map((post) => (
        <PostCard key={post.slug} post={post} />
      ))}
    </main>
  );
}

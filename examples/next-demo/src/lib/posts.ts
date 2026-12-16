export type Post = { slug: string; title: string };

const posts: Post[] = [
  { slug: 'hello', title: 'Hello Phorge' },
  { slug: 'react', title: 'React in a PHP IDE' },
];

export async function getPosts(): Promise<Post[]> {
  return posts;
}

export async function getPost(slug: string): Promise<Post | undefined> {
  return posts.find((p) => p.slug === slug);
}

'use client';

import { useState } from 'react';
import type { Post } from '@/lib/posts';

export function PostCard({ post }: { post: Post }) {
  const [liked, setLiked] = useState(false);
  return (
    <div className="card">
      <a href={`/blog/${post.slug}`}>{post.title}</a>
      <button onClick={() => setLiked(!liked)}>{liked ? '♥' : '♡'}</button>
    </div>
  );
}

export interface Comment {
  id: string;
  version: string;
  path: string | null;
  source: string;
  title: string;
  body: string;
  created_at: string;
  updated_at: string;
}
export interface Analysis {
  kind: string;
  index: number;
  description?: string | null;
  status: string;
  reason?: string | null;
}
export interface CommentPage {
  snapshot?: string;
  comments: Comment[];
  total: number;
  next_offset?: number | null;
}
export interface CommentResult {
  comment: Comment;
  deleted: boolean;
  media: { analysis?: Analysis[]; next_analysis_offset?: number | null };
}
export interface ImageRef {
  image_index: number;
  target: string;
  start_line: number;
}
export interface VideoRef {
  video_index: number;
  video_id: string;
  provider: string;
  start_line: number;
}
export interface Outline {
  revision: string;
  images: ImageRef[];
  videos: VideoRef[];
  next_offset?: number | null;
}
export interface Description {
  reason?: string | null;
  status: string;
  description?: string | null;
}
export interface Video {
  status: string;
  error?: string | null;
  metadata?: {
    title: string;
    description: string;
    channel: string;
    channel_id: string;
    duration?: string | null;
    published_at: string;
    tags: string[];
    public_recording?: boolean;
  } | null;
  analysis?: {
    status: string;
    text?: string | null;
    reason?: string | null;
  } | null;
}
export interface Match {
  match?: {
    origin: string;
    comment_version?: string | null;
    media_index?: number | null;
    media_kind?: string | null;
    analysis_offset?: number | null;
  };
  path: string;
  snippet: string;
  matched_terms?: string[];
  snippet_ranges?: [number, number][];
  path_ranges?: [number, number][];
  image_index?: number | null;
  video_index?: number | null;
  comment_id?: string | null;
  revision: string;
}
export interface ToolResults {
  list_vaults: { vaults: string[] };
  get_outline: Outline;
  list_comments: CommentPage;
  get_comment: CommentResult;
  delete_comment: CommentResult;
  get_image_description: Description;
  get_video_metadata: Video;
  search_notes: { results: Match[] };
}

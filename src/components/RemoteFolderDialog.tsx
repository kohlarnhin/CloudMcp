import { useEffect, useState } from 'react';
import { ArrowUp, Folder, Home, Loader2 } from 'lucide-react';
import { native, onRemoteFolderRequest } from '../lib/desktop';
import Button from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { Input } from './ui/input';

interface Listing { path: string; parent: string | null; home: string; dirs: string[] }
type Request = { title: string; resolve: (path: string | null) => void };

/** Folder chooser for a remote node, which has no system file dialog. */
export function RemoteFolderDialog() {
  const [request, setRequest] = useState<Request | null>(null);
  const [listing, setListing] = useState<Listing | null>(null);
  const [typed, setTyped] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    onRemoteFolderRequest(setRequest);
    return () => onRemoteFolderRequest(null);
  }, []);
  const go = async (path: string | null) => {
    setLoading(true);
    try {
      const next = await native<Listing>('browse_dirs', { path });
      setListing(next);
      setTyped(next.path);
      setError(null);
    } catch (e) {
      setError(String(e).replace(/^Error: /, ''));
    } finally {
      setLoading(false);
    }
  };
  useEffect(() => { if (request) void go(null); }, [request]);
  if (!request) return null;
  const join = (name: string) => `${listing!.path.replace(/\/$/, '')}/${name}`;

  return <Dialog open onOpenChange={next => { if (!next) request.resolve(null); }}>
    <DialogContent data-remote-folder className="max-w-lg">
      <DialogHeader>
        <DialogTitle>选择目录</DialogTitle>
        <DialogDescription>{request.title}</DialogDescription>
      </DialogHeader>
      <form className="flex gap-2" onSubmit={event => { event.preventDefault(); void go(typed); }}>
        <Button type="button" size="icon" variant="outline" aria-label="主目录" onClick={() => { void go(listing?.home ?? null); }}><Home /></Button>
        <Button type="button" size="icon" variant="outline" aria-label="上一级" disabled={!listing?.parent}
          onClick={() => { void go(listing?.parent ?? null); }}><ArrowUp /></Button>
        <Input className="font-mono text-xs" value={typed} onChange={event => setTyped(event.target.value)} />
      </form>
      {error && <p className="text-xs text-destructive">{error}</p>}
      <ul className="h1-group h-64 overflow-y-auto p-1">
        {loading && !listing && <li className="flex justify-center p-6"><Loader2 className="animate-spin" /></li>}
        {listing?.dirs.length === 0 && <li className="p-4 text-center text-xs text-muted-foreground">没有子目录</li>}
        {listing?.dirs.map(name => <li key={name}>
          <button type="button" className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-[13px] hover:bg-accent"
            onClick={() => { void go(join(name)); }}>
            <Folder size={14} className="shrink-0 text-muted-foreground" /><span className="dash-truncate">{name}</span>
          </button>
        </li>)}
      </ul>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={() => request.resolve(null)}>取消</Button>
        <Button type="button" disabled={!listing || loading} onClick={() => request.resolve(listing!.path)}>选择此目录</Button>
      </div>
    </DialogContent>
  </Dialog>;
}

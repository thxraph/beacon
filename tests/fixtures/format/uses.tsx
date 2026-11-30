import React, { useState } from 'react';
import * as ui from './ui';
import Card from './card';

export const Panel = ({ title }: { title: string }) => {
  const [open, setOpen] = useState(false);
  return (
    <ui.Frame>
      <Card title={title} onClick={() => setOpen(!open)} />
      <Badge />
    </ui.Frame>
  );
};

function Badge() {
  return <span>{React.version}</span>;
}

export default function App() {
  return <Panel title="x" />;
}

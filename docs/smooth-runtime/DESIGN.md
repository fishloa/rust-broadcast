# smooth-runtime: design notes

## Tried and not kept

- **Fewer requests to a server that answers 404 for expired fragments** (#5254, reverted). Once every
  chunk of the last manifest may have left the server, the manifest was asked for before the missing
  chunk instead of after it. With a window of two 2 s chunks and a 120 s outage that is 166 fragment
  requests instead of 232 (74 instead of 110 when the host's backoff goes up to 8 s). But the extra
  request is also an extra look at whether the server is back. Over 120 outages of 6 to 90 s the mean
  time from the end of the outage to the first chunk went from 1.86 to 1.59 s with a backoff of up to
  4 s, and from 2.85 to 3.60 s with one of up to 8 s; with a window of three chunks and the 4 s backoff
  there were 12 % more requests (9946 instead of 8902). A viewer waiting longer weighs more than a
  few requests answered with 404. An earlier form asked for the manifest as soon as the one chunk had
  expired; it also lost up to a whole window of media on servers that keep chunks a little longer than
  they list them.

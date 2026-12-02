(ns portable.queue)

(defn queue [items]
  (into clojure.lang.PersistentQueue/EMPTY items))

(let [e clojure.lang.PersistentQueue/EMPTY]
  (prn [:empty (nil? e) (if e :truthy :falsey) (empty? e) (count e)
        (seq e) (peek e) (seq (pop e)) (count (pop e)) (peek nil) (pop nil)])
  (prn [:class (instance? clojure.lang.PersistentQueue e) (instance? Object e)
        (instance? Class clojure.lang.PersistentQueue)
        (instance? clojure.lang.IEditableCollection e)
        (instance? clojure.lang.IEditableCollection [])
        (instance? clojure.lang.IEditableCollection {})]))

(defn fifo [put front remove]
  (let [q (put (queue [])
               (do (prn :put-nil) nil)
               (do (prn :put-first) :first)
               :middle)
        popped (remove q)
        renewed (put popped :last)]
    [(seq q) (count q) (front q) (front popped) (seq renewed)
     (seq (remove (remove (remove q))))]))

(prn [:fifo (fifo conj peek pop)])

(let [q (queue [nil :a :b])]
  (prn [:reads (first q) (second q) (next q) (nnext q) (count (next q))])
  (prn [:into (seq (queue [:new nil])) (into [] q) (into '(:existing) q)
        (seq (into (queue [:old]) q))])
  (prn [:equality (= q '(nil :a :b)) (= [nil :a :b] q) (= q [:a :b nil])
        (= clojure.lang.PersistentQueue/EMPTY [])])
  (let [m (with-meta q {:keep true})]
    (prn [:meta (meta m) (meta (conj m :last)) (meta (pop m))
          (meta (empty m)) (meta (into m [1 2])) (meta (seq m))])
    (prn [:empty-keeps-class (instance? clojure.lang.PersistentQueue (empty m))
          (seq (empty m))])))

(ns portable.overloads)

(defn step
  "Return a function that closes over value, or call it right away."
  ([value]
   (fn
     ([] value)
     ([x] [value x])
     ([x y] [value x y])))
  ([value x] ((step value) x)))

(let [f (step :seed)
      x (first *command-line-args*)]
  (prn [(f) (f x) (f x *command-line-args*) (step :fast x)]))
